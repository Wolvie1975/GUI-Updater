//! Runs a real upgrade through dnf5daemon-server and prints every signal.
//! Milestone 2 of the build spec. Refuses to run outside a virtual machine.

#[path = "../dnf.rs"]
mod dnf;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::future::Future;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_lite::{StreamExt, future};

use zbus::{Connection, Message, MessageStream, Structure, Variant};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "Usage: daemon-test [--resolve-only] [--trust-keys]
Upgrades this virtual machine and prints every signal.
  --resolve-only  stop once the changes are worked out; install nothing
  --trust-keys    accept new repository signing keys (refused otherwise)";

fn main() -> Result<()> {
    let (mut resolve_only, mut trust_keys) = (false, false);
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--resolve-only" => resolve_only = true,
            "--trust-keys" => trust_keys = true,
            _ => return Err(format!("Unknown option: {arg}\n{USAGE}").into()),
        }
    }
    let in_vm = Command::new("systemd-detect-virt")
        .args(["--vm", "--quiet"])
        .status()?
        .success();
    if !in_vm {
        return Err(
            "This upgrades the system it runs on, so it only runs in a virtual machine.".into(),
        );
    }

    let since = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let _agent = PasswordAgent::start()?;
    let result = zbus::block_on(run(resolve_only, trust_keys));
    println!("\nPassword prompts answered: {}", passwords_since(since)?);
    result
}

async fn run(resolve_only: bool, trust_keys: bool) -> Result<()> {
    let connection = Connection::system().await?;
    let session = dnf::Session::open(&connection).await?;
    let mut watcher = Watcher {
        signals: session.signals().await?,
        session: &session,
        started: Instant::now(),
        counts: BTreeMap::new(),
        acted_on: BTreeSet::new(),
        trust_keys,
    };

    watcher.during("clean", session.expire_cache()).await?;
    watcher
        .during("read_all_repos", session.read_repos())
        .await?;
    let plan = watcher
        .during("upgrade + resolve", session.plan_upgrade())
        .await?;

    println!("\nPlan: result {}, {} items", plan.result, plan.items.len());
    for item in &plan.items {
        let action = match &item.skipped {
            Some(reason) => format!("Skipped ({reason})"),
            None => item.action.clone(),
        };
        println!("  {action} {}-{}.{}", item.name, item.evr, item.arch);
    }
    for problem in &plan.problems {
        println!("  problem: {problem}");
    }
    let inbound = plan.items.iter().filter(|i| i.is_inbound()).count();
    let bytes: u64 = plan
        .items
        .iter()
        .filter(|i| i.is_inbound())
        .map(|i| i.download_size)
        .sum();
    println!("Inbound: {inbound} packages, {bytes} bytes\n");

    if plan.result == 2 {
        return Err("resolve failed".into());
    }
    if !resolve_only && !plan.items.is_empty() {
        watcher.during("do_transaction", session.run_plan()).await?;
    }

    println!("\nSignals received:");
    for (name, count) in &watcher.counts {
        println!("  {count:6} {name}");
    }
    println!(
        "Packages named by transaction_action_start: {}",
        watcher.acted_on.len()
    );
    session.close().await?;
    Ok(())
}

struct Watcher<'a> {
    signals: MessageStream,
    session: &'a dnf::Session,
    started: Instant,
    counts: BTreeMap<String, u32>,
    acted_on: BTreeSet<String>,
    trust_keys: bool,
}

impl Watcher<'_> {
    /// Wait for a call while printing the signals that arrive during it.
    async fn during<T>(
        &mut self,
        name: &str,
        call: impl Future<Output = zbus::Result<T>>,
    ) -> Result<T> {
        self.say(&format!("CALL   {name}"));
        let result = future::or(async { Some(call.await) }, async {
            while let Some(signal) = self.signals.next().await {
                self.show(signal).await;
            }
            None
        })
        .await;
        // Signals sent before the reply may still be queued.
        while let Some(Some(signal)) = future::poll_once(self.signals.next()).await {
            self.show(signal).await;
        }
        let result = result.ok_or("the D-Bus connection closed")?;
        self.say(&match &result {
            Ok(_) => format!("RETURN {name}"),
            Err(error) => format!("ERROR  {name}: {error}"),
        });
        Ok(result?)
    }

    fn say(&self, text: &str) {
        println!("[{:8.3}] {text}", self.started.elapsed().as_secs_f64());
    }

    async fn show(&mut self, signal: zbus::Result<Message>) {
        let signal = match signal {
            Ok(signal) if self.session.owns(&signal) => signal,
            Ok(_) => return self.say("signal for another session, ignored"),
            Err(error) => return self.say(&format!("bad signal: {error}")),
        };
        let name = signal
            .header()
            .member()
            .map(|m| m.to_string())
            .unwrap_or_default();
        *self.counts.entry(name.clone()).or_default() += 1;
        let body = signal.body();
        let Ok(body) = body.deserialize::<Structure>() else {
            return self.say(&format!("signal {name}: unreadable"));
        };
        let fields = &body.fields()[1..];
        let text: Vec<_> = fields.iter().map(|f| f.to_string()).collect();
        self.say(&format!("signal {name} {}", text.join(" ")));

        match (name.as_str(), fields.first()) {
            ("transaction_action_start", Some(Variant::Str(nevra))) => {
                self.acted_on.insert(nevra.to_string());
            }
            ("repo_key_import_request", Some(Variant::Str(key))) => {
                self.say(&format!("answering key {key}: {}", self.trust_keys));
                if let Err(error) = self.session.answer_key(key, self.trust_keys).await {
                    self.say(&format!("could not answer: {error}"));
                }
            }
            _ => {}
        }
    }
}

/// Asks for the password in the terminal. A desktop has its own dialog for this.
struct PasswordAgent(Child);

impl PasswordAgent {
    fn start() -> Result<Self> {
        let agent = Command::new("pkttyagent")
            .args(["--process", &std::process::id().to_string()])
            .stdin(Stdio::inherit())
            .spawn()?;
        // Give it time to register before the first call that needs it.
        std::thread::sleep(Duration::from_secs(1));
        Ok(Self(agent))
    }
}

impl Drop for PasswordAgent {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Counts correct passwords given to polkit. Polkit does not log these itself, but
/// the audit log records each one.
fn passwords_since(since: u64) -> Result<usize> {
    std::thread::sleep(Duration::from_secs(1));
    let log = Command::new("journalctl")
        .args(["--output=cat", "--no-pager", &format!("--since=@{since}")])
        .arg("_TRANSPORT=audit")
        .output()?;
    if !log.status.success() {
        return Err(format!(
            "could not read the journal: {}",
            String::from_utf8_lossy(&log.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&log.stdout)
        .lines()
        .filter(|l| {
            l.starts_with("USER_AUTH")
                && l.contains("polkit-agent-helper")
                && l.contains("res=success")
        })
        .count())
}
