//! Runs the upgrade, and defines what a run reports.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::pin::pin;
use std::process;

use async_channel::{Receiver, Sender};
use futures_lite::{StreamExt, future};
use zbus::{Connection, Message, MessageStream, Structure, Variant};

use crate::dnf::{Item, Plan, Session};

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Refreshing {
        repo: String,
    },
    Resolving,
    /// The password dialog may be open.
    Authorizing,
    Downloading {
        done: u64,
        total: u64,
    },
    /// `index` counts from 1.
    Installing {
        package: String,
        index: u32,
        count: u32,
    },
    /// `step` counts the scripts that run after the last package, and is 0 before that.
    RunningScripts {
        package: String,
        step: u32,
    },
    CheckingRestart,
    /// Only for the log.
    Note(String),
    Finished {
        changed: Vec<Change>,
        skipped: Vec<String>,
        restart: Restart,
    },
    Cancelled {
        note: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub name: String,
    /// `None` for a new install.
    pub old: Option<String>,
    pub new: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Restart {
    Needed,
    NotNeeded,
    /// The check itself failed.
    Unknown,
}

/// What the window can tell a run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Cancel,
}

pub const STAGES: usize = 4;

impl Progress {
    /// Index of the stage this belongs to, if it moves the run along.
    pub fn stage(&self) -> Option<usize> {
        match self {
            Self::Refreshing { .. } => Some(0),
            Self::Resolving => Some(1),
            Self::Authorizing | Self::Downloading { .. } => Some(2),
            Self::Installing { .. } | Self::RunningScripts { .. } => Some(3),
            _ => None,
        }
    }

    /// Position of the overall bar from 0 to 1. `None` leaves it where it is.
    pub fn fraction(&self) -> Option<f64> {
        let part = |done: f64, total: f64| {
            if total > 0.0 {
                (done / total).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        match self {
            Self::Refreshing { .. } => Some(0.0),
            Self::Resolving => Some(0.08),
            Self::Authorizing => Some(0.14),
            Self::Downloading { done, total } => {
                Some(0.14 + 0.41 * part(*done as f64, *total as f64))
            }
            Self::Installing { index, count, .. } => {
                Some(0.55 + 0.30 * part(index.saturating_sub(1).into(), (*count).into()))
            }
            // Nobody knows how many scripts are left, so slow down towards the end.
            Self::RunningScripts { step, .. } if *step > 0 => {
                let step = f64::from(*step);
                Some(0.85 + 0.14 * step / (step + 20.0))
            }
            Self::CheckingRestart => Some(0.99),
            Self::Finished { .. } => Some(1.0),
            _ => None,
        }
    }
}

const DAEMON: &str = "dnf5daemon-server";
const NOTHING_CHANGED: &str = "Nothing was changed.";
const BAD_SIGNATURE: &str = "A package has a signature this computer does not trust. Its repository may have a new signing key, or the package may have been tampered with. To see the key before deciding, run \"sudo dnf upgrade\" in a terminal.";

/// Upgrade this system, reporting each step until one of `Finished`, `Cancelled` or `Failed`.
pub async fn run(progress: Sender<Progress>, commands: Receiver<Command>) {
    let last = match Run::open(progress.clone(), commands).await {
        Ok(mut run) => {
            let last = run.upgrade().await;
            // The result stands even if the connection cannot be closed.
            let _ = run.session.clone().abandon().await;
            last.unwrap_or_else(|stop| stop)
        }
        Err(error) => Progress::Failed {
            reason: format!("{} {NOTHING_CHANGED}", explain(&error)),
        },
    };
    // Fails only when the window is gone.
    let _ = progress.send(last).await;
}

struct Run {
    session: Session,
    signals: MessageStream,
    progress: Sender<Progress>,
    commands: Receiver<Command>,
    tracker: Tracker,
}

enum Event<T> {
    Returned(zbus::Result<T>),
    Signal(Option<zbus::Result<Message>>),
    Command(Command),
}

impl Run {
    async fn open(progress: Sender<Progress>, commands: Receiver<Command>) -> zbus::Result<Self> {
        let session = Session::open(&Connection::system().await?).await?;
        Ok(Self {
            signals: session.signals().await?,
            session,
            progress,
            commands,
            tracker: Tracker::default(),
        })
    }

    async fn send(&self, progress: Progress) {
        let _ = self.progress.send(progress).await;
    }

    /// `Err` is a run that ended early, not only one that failed.
    async fn upgrade(&mut self) -> Result<Progress, Progress> {
        let session = self.session.clone();
        self.during(true, session.expire_cache()).await?;
        self.during(true, session.read_repos()).await?;
        self.send(Progress::Resolving).await;
        let plan = self.during(true, session.plan_upgrade()).await?;
        for problem in &plan.problems {
            self.send(Progress::Note(problem.clone())).await;
        }
        if plan.result == 2 {
            return Err(Progress::Failed {
                reason: format!(
                    "The updates do not fit together. The log has the details. {NOTHING_CHANGED}"
                ),
            });
        }

        let mut restart = None;
        if plan.items.iter().any(Item::is_inbound) {
            self.tracker.expect(&plan);
            self.send(Progress::Authorizing).await;
            match self.during(true, session.authorize()).await {
                Ok(true) => {}
                Ok(false) => return Err(cancelled("The password was not entered.")),
                Err(stop) => {
                    // The dialog may still be open.
                    let _ = session.stop_authorizing().await;
                    return Err(stop);
                }
            }
            // Downloading separately is what makes Cancel safe: `Goal.cancel` is stuck
            // behind the running transaction in dnf5daemon-server 5.4.10.
            self.during(true, session.download()).await?;
            if let Err(stop) = self.during(false, session.run_plan()).await {
                // Upgrading the daemon restarts it, which looks like a failure to us.
                let restarted = self.tracker.touched && plan.items.iter().any(|i| i.name == DAEMON);
                if !restarted || !is_installed(&plan).await {
                    return Err(stop);
                }
                self.send(Progress::Note(
                    "The update service was upgraded and restarted. Every package is installed."
                        .into(),
                ))
                .await;
                restart = Some(Restart::Needed);
            }
        }
        self.send(Progress::CheckingRestart).await;
        Ok(Progress::Finished {
            changed: changes(&plan),
            skipped: self.tracker.failed_repos().chain(skipped(&plan)).collect(),
            restart: match restart {
                Some(restart) => restart,
                None => check_restart().await,
            },
        })
    }

    /// Wait for a call while handling signals and commands. Before the install,
    /// Cancel just stops waiting: nothing the daemon may still be doing changes the system.
    async fn during<T>(
        &mut self,
        can_cancel: bool,
        call: impl Future<Output = zbus::Result<T>>,
    ) -> Result<T, Progress> {
        let mut call = pin!(call);
        let result = loop {
            let event = future::or(
                async { Event::Signal(self.signals.next().await) },
                future::or(async { Event::Returned(call.as_mut().await) }, async {
                    match self.commands.recv().await {
                        Ok(command) => Event::Command(command),
                        // The window is gone. Let the upgrade finish.
                        Err(_) => future::pending().await,
                    }
                }),
            )
            .await;
            match event {
                Event::Returned(result) => break result,
                Event::Signal(Some(Ok(signal))) => self.on_signal(&signal).await,
                Event::Signal(Some(Err(_))) => {}
                Event::Signal(None) => {
                    break Err(zbus::Error::Failure(
                        "the connection to the update service closed".into(),
                    ));
                }
                Event::Command(Command::Cancel) if can_cancel => {
                    return Err(cancelled("Upgrade cancelled."));
                }
                Event::Command(Command::Cancel) => {}
            }
        };
        result.map_err(|error| self.stopped(&error))
    }

    async fn on_signal(&mut self, signal: &Message) {
        if !self.session.owns(signal) {
            return;
        }
        let body = signal.body();
        let (Some(name), Ok(body)) = (
            signal.header().member().map(|m| m.to_string()),
            body.deserialize::<Structure>(),
        ) else {
            return;
        };
        let fields = &body.fields()[1..];
        if let Some(progress) = self.tracker.on_signal(&name, fields) {
            self.send(progress).await;
        }
    }

    /// How the run ends when a call returns an error.
    fn stopped(&self, error: &zbus::Error) -> Progress {
        let text = explain(error);
        if is_refused(error) {
            return cancelled("The password was not entered.");
        }
        let reason = if text.contains("ignature verification failed") {
            format!("{BAD_SIGNATURE} {NOTHING_CHANGED}")
        } else if self.tracker.touched {
            format!("{text} Some packages may already be installed.")
        } else if self.tracker.started {
            // RPM stopped before the first package. The daemon does not say why, but this
            // is what happens when another program holds RPM's lock.
            format!(
                "Another program may be installing packages. Wait for it to finish, then try again. {NOTHING_CHANGED}"
            )
        } else {
            format!("{text} {NOTHING_CHANGED}")
        };
        Progress::Failed { reason }
    }
}

fn cancelled(note: &str) -> Progress {
    Progress::Cancelled {
        note: format!("{note} {NOTHING_CHANGED}"),
    }
}

fn is_refused(error: &zbus::Error) -> bool {
    explain(error).to_lowercase().contains("not authorized")
}

/// The daemon's own words where it has any.
fn explain(error: &zbus::Error) -> String {
    let text = match error {
        zbus::Error::MethodError(_, Some(text), _) => text.clone(),
        other => other.to_string(),
    };
    let text = text.trim();
    if text.ends_with(['.', '!']) {
        text.into()
    } else {
        format!("{text}.")
    }
}

/// Turns the daemon's signals into progress.
#[derive(Default)]
struct Tracker {
    /// Shown name of each package going in, by the name signals use.
    inbound: HashMap<String, String>,
    download_total: u64,
    /// Size and bytes received, by download ID.
    downloads: HashMap<String, (u64, u64)>,
    /// Shown name of each repository, and why it failed if it did.
    repos: BTreeMap<String, (String, Option<String>)>,
    /// RPM has the packages.
    started: bool,
    /// RPM has begun changing the system.
    touched: bool,
    installed: u32,
    /// Installs and removals left.
    actions_left: u64,
    final_scripts: u32,
}

/// `transaction_action_start` for taking an old version off.
const ACTION_REMOVE: u64 = 1;

impl Tracker {
    fn expect(&mut self, plan: &Plan) {
        let inbound = plan.items.iter().filter(|i| i.is_inbound());
        self.download_total = inbound.clone().map(|i| i.download_size).sum();
        self.inbound = inbound
            .map(|i| (i.nevra.clone(), format!("{} {}", i.name, i.evr)))
            .collect();
    }

    fn failed_repos(&self) -> impl Iterator<Item = String> {
        self.repos.values().filter_map(|(name, error)| {
            let error = error.as_ref()?;
            Some(if error.contains("Signing key not found") {
                format!("{name} (repository): the update service does not trust its signing key")
            } else {
                format!("{name} (repository): {error}")
            })
        })
    }

    fn shown(&self, nevra: &str) -> String {
        self.inbound.get(nevra).cloned().unwrap_or_else(|| {
            // Not from the plan, such as an old version going away. Drop what is noise.
            let name = nevra.rsplit_once('.').map_or(nevra, |(name, _)| name);
            name.replacen("-0:", " ", 1)
        })
    }

    fn on_signal(&mut self, name: &str, fields: &[Variant<'_>]) -> Option<Progress> {
        let id = text(fields, 0);
        let is_package = id.starts_with("package:");
        match name {
            "download_add_new" if id.starts_with("repo:") => {
                let repo = text(fields, 1);
                let known = self.repos.insert(id, (repo.clone(), None)).is_some();
                (!known).then_some(Progress::Refreshing { repo })
            }
            "download_end" if id.starts_with("repo:") && number(fields, 1) >= 2 => {
                let repo = self.repos.get_mut(&id)?;
                repo.1 = Some(text(fields, 2));
                Some(Progress::Note(format!(
                    "Could not use {}: {}",
                    repo.0,
                    text(fields, 2)
                )))
            }
            "download_add_new" if is_package => {
                self.downloads.insert(id, (number(fields, 2), 0));
                Some(self.downloading())
            }
            "download_progress" if is_package => {
                self.downloads
                    .insert(id, (number(fields, 1), number(fields, 2)));
                Some(self.downloading())
            }
            // 0 is downloaded and 1 is already there.
            "download_end" if is_package && number(fields, 1) < 2 => {
                if let Some((size, done)) = self.downloads.get_mut(&id) {
                    *done = *size;
                }
                Some(self.downloading())
            }
            // A repository tries many mirrors, and says so itself if none works.
            "download_mirror_failure" if is_package => Some(Progress::Note(format!(
                "Trying another mirror: {}",
                text(fields, 1)
            ))),
            "transaction_before_begin" => {
                self.started = true;
                self.actions_left = number(fields, 0);
                Some(Progress::Note("Download complete, starting install".into()))
            }
            "transaction_action_start" if number(fields, 1) != ACTION_REMOVE => {
                self.touched = true;
                self.installed += 1;
                Some(Progress::Installing {
                    package: self.shown(&id),
                    index: self.installed,
                    count: (self.inbound.len() as u32).max(self.installed),
                })
            }
            "transaction_action_stop" => {
                self.actions_left = self.actions_left.saturating_sub(1);
                None
            }
            "transaction_script_start" if self.started => {
                self.touched = true;
                if self.actions_left == 0 {
                    self.final_scripts += 1;
                }
                Some(Progress::RunningScripts {
                    package: self.shown(&id),
                    step: self.final_scripts,
                })
            }
            "transaction_script_error" | "transaction_unpack_error" => Some(Progress::Note(
                format!("Problem while installing {}", self.shown(&id)),
            )),
            _ => None,
        }
    }

    fn downloading(&self) -> Progress {
        Progress::Downloading {
            done: self.downloads.values().map(|(_, done)| done).sum(),
            total: self.download_total,
        }
    }
}

fn plain(value: &Variant<'_>) -> String {
    match value {
        Variant::Str(text) => text.to_string(),
        other => other.to_string(),
    }
}

fn text(fields: &[Variant<'_>], index: usize) -> String {
    fields.get(index).map(plain).unwrap_or_default()
}

fn number(fields: &[Variant<'_>], index: usize) -> u64 {
    match fields.get(index) {
        Some(Variant::U64(n)) => *n,
        Some(Variant::I64(n)) => (*n).try_into().unwrap_or(0),
        Some(Variant::U32(n)) => (*n).into(),
        _ => 0,
    }
}

fn changes(plan: &Plan) -> Vec<Change> {
    let old = |new: &Item| {
        plan.items
            .iter()
            .find(|i| i.action == "Replaced" && i.name == new.name && i.arch == new.arch)
            .map(|i| i.evr.clone())
    };
    let mut changes: Vec<_> = plan
        .items
        .iter()
        .filter(|i| i.is_inbound())
        .map(|i| Change {
            name: i.name.clone(),
            old: old(i),
            new: i.evr.clone(),
        })
        .collect();
    changes.sort_by(|a, b| a.name.cmp(&b.name));
    changes
}

fn skipped(plan: &Plan) -> impl Iterator<Item = String> {
    plan.items.iter().filter_map(|i| {
        i.skipped
            .as_ref()
            .map(|reason| format!("{} {}: {reason}", i.name, i.evr))
    })
}

/// Whether the system matches the plan: new packages on, replaced ones off.
async fn is_installed(plan: &Plan) -> bool {
    let format = "%{name}-%{epochnum}:%{version}-%{release}.%{arch}\n";
    let Some(list) = output("rpm", &["-qa", "--qf", format]).await else {
        return false;
    };
    let installed: HashSet<_> = list.lines().collect();
    plan.items.iter().all(|item| {
        let present = installed.contains(item.nevra.as_str());
        match item.action.as_str() {
            _ if item.is_inbound() => present,
            "Replaced" | "Remove" => !present,
            _ => true,
        }
    })
}

async fn check_restart() -> Restart {
    // --assumeno stops it from waiting on a signing key question.
    let arguments = ["60", "dnf", "--assumeno", "needs-restarting", "--json"];
    output("timeout", &arguments)
        .await
        .map_or(Restart::Unknown, |json| parse_restart(&json))
}

fn parse_restart(json: &str) -> Restart {
    let json: String = json.split_whitespace().collect();
    if json.contains("\"reboot_required\":true") {
        Restart::Needed
    } else if json.contains("\"reboot_required\":false") {
        Restart::NotNeeded
    } else {
        Restart::Unknown
    }
}

/// What a program printed. It runs on its own thread so the window stays responsive.
/// `needs-restarting` exits with 1 when a restart is needed, so the exit code is not checked.
async fn output(program: &'static str, arguments: &[&str]) -> Option<String> {
    let arguments: Vec<_> = arguments.iter().map(|a| a.to_string()).collect();
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let output = process::Command::new(program)
            .args(arguments)
            .env("LC_ALL", "C.UTF-8")
            .stdin(process::Stdio::null())
            .stderr(process::Stdio::null())
            .output();
        let _ = sender.send_blocking(output);
    });
    let output = receiver.recv().await.ok()?.ok()?;
    String::from_utf8(output.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_shares_match_the_spec() {
        let at = |p: Progress| p.fraction().unwrap();
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} != {b}");
        let install = |index| Progress::Installing {
            package: String::new(),
            index,
            count: 9,
        };
        close(at(Progress::Resolving), 0.08);
        close(at(Progress::Downloading { done: 0, total: 10 }), 0.14);
        close(
            at(Progress::Downloading {
                done: 10,
                total: 10,
            }),
            0.55,
        );
        close(at(install(1)), 0.55);
        close(at(install(10)), 0.85);
        close(at(Progress::CheckingRestart), 0.99);
        let script = |step| Progress::RunningScripts {
            package: String::new(),
            step,
        };
        assert_eq!(script(0).fraction(), None);
        assert!(at(script(1)) > 0.85 && at(script(1000)) < 0.99);
    }

    #[test]
    fn odd_totals_stay_in_range() {
        for (done, total) in [(0, 0), (5, 0), (20, 10)] {
            let f = Progress::Downloading { done, total }.fraction().unwrap();
            assert!((0.14..=0.55 + 1e-9).contains(&f));
        }
    }

    fn item(action: &str, name: &str, evr: &str) -> Item {
        Item {
            action: action.into(),
            skipped: None,
            name: name.into(),
            nevra: format!("{name}-0:{evr}.x86_64"),
            evr: evr.into(),
            arch: "x86_64".into(),
            download_size: 100,
        }
    }

    #[test]
    fn signals_become_progress() {
        let plan = Plan {
            items: vec![
                item("Upgrade", "curl", "2-1"),
                item("Replaced", "curl", "1-1"),
                item("Install", "new", "1-1"),
            ],
            result: 0,
            problems: vec![],
        };
        let mut t = Tracker::default();
        t.expect(&plan);
        let mut send = |name: &str, fields: Vec<Variant<'static>>| t.on_signal(name, &fields);
        let download = |done| Some(Progress::Downloading { done, total: 200 });
        assert_eq!(
            send(
                "download_add_new",
                vec!["package:1".into(), "curl".into(), 100i64.into()]
            ),
            download(0)
        );
        assert_eq!(
            send(
                "download_progress",
                vec!["package:1".into(), 100i64.into(), 40i64.into()]
            ),
            download(40)
        );
        assert_eq!(
            send(
                "download_end",
                vec!["package:1".into(), 0u32.into(), "".into()]
            ),
            download(100)
        );
        send("transaction_before_begin", vec![3u64.into()]);
        let start =
            |nevra: &'static str, action: u32| vec![nevra.into(), action.into(), 9u64.into()];
        assert_eq!(
            send("transaction_action_start", start("curl-0:2-1.x86_64", 2)),
            Some(Progress::Installing {
                package: "curl 2-1".into(),
                index: 1,
                count: 2
            })
        );
        let script = |step| {
            Some(Progress::RunningScripts {
                package: "curl 2-1".into(),
                step,
            })
        };
        assert_eq!(
            send("transaction_script_start", start("curl-0:2-1.x86_64", 6)),
            script(0)
        );
        assert_eq!(
            send("transaction_action_start", start("curl-0:1-1.x86_64", 1)),
            None
        );
        for _ in 0..3 {
            send("transaction_action_stop", vec!["x".into(), 9u64.into()]);
        }
        assert_eq!(
            send("transaction_script_start", start("curl-0:2-1.x86_64", 6)),
            script(1)
        );

        assert_eq!(
            t.shown("man-db-0:2.13.1-4.fc45.x86_64"),
            "man-db 2.13.1-4.fc45"
        );

        let changed = changes(&plan);
        assert_eq!(changed[0].old.as_deref(), Some("1-1"));
        assert_eq!(changed[1].old, None);
    }

    #[test]
    fn restart_check_output() {
        assert_eq!(
            parse_restart("[ { \"reboot_required\": true } ]"),
            Restart::Needed
        );
        assert_eq!(
            parse_restart("[{\"reboot_required\":false}]"),
            Restart::NotNeeded
        );
        assert_eq!(parse_restart("error"), Restart::Unknown);
    }

    #[test]
    fn a_failed_repository_is_reported() {
        let mut t = Tracker::default();
        let mut send = |name: &str, fields: Vec<Variant<'static>>| t.on_signal(name, &fields);
        let add = || vec!["repo:a".into(), "Repo A".into(), (-1i64).into()];
        assert_eq!(
            send("download_add_new", add()),
            Some(Progress::Refreshing {
                repo: "Repo A".into()
            })
        );
        send(
            "download_end",
            vec!["repo:a".into(), 0u32.into(), "".into()],
        );
        // The daemon announces it again to check the signature.
        assert_eq!(send("download_add_new", add()), None);
        send(
            "download_end",
            vec!["repo:a".into(), 2u32.into(), "Signing key not found".into()],
        );
        let failed: Vec<_> = t.failed_repos().collect();
        assert_eq!(failed.len(), 1);
        assert!(failed[0].starts_with("Repo A (repository): the update service does not trust"));
    }
}
