//! D-Bus client for `dnf5daemon-server` (org.rpm.dnf.v0).

use std::collections::HashMap;
use std::num::NonZero;
use std::path::Path;

use zbus::{
    Connection, MatchRule, Message, MessageStream, OwnedObjectPath, OwnedVariant, Variant, message,
    proxy,
};

pub const SERVICE: &str = "org.rpm.dnf.v0";
const CACHE_DIR: &str = "/var/cache/dnf5daemon-server";
const MANAGER_PATH: &str = "/org/rpm/dnf/v0";

type Options<'a> = HashMap<&'a str, Variant<'a>>;
type Attributes = HashMap<String, OwnedVariant>;
/// Object type, action, reason, item attributes, package attributes.
type RawItem = (String, String, String, Attributes, Attributes);

#[proxy(
    interface = "org.rpm.dnf.v0.SessionManager",
    default_service = "org.rpm.dnf.v0",
    default_path = "/org/rpm/dnf/v0"
)]
trait SessionManager {
    #[zbus(name = "open_session")]
    fn open_session(&self, options: Options<'_>) -> zbus::Result<OwnedObjectPath>;
    #[zbus(name = "close_session")]
    fn close_session(&self, session: &OwnedObjectPath) -> zbus::Result<bool>;
}

#[proxy(interface = "org.rpm.dnf.v0.Base", default_service = "org.rpm.dnf.v0")]
trait Base {
    #[zbus(name = "clean")]
    fn clean(&self, cache_type: &str) -> zbus::Result<(bool, String)>;
    #[zbus(name = "read_all_repos")]
    fn read_all_repos(&self) -> zbus::Result<bool>;
    #[zbus(name = "reset")]
    fn reset(&self) -> zbus::Result<(bool, String)>;
}

#[proxy(
    interface = "org.rpm.dnf.v0.rpm.Rpm",
    default_service = "org.rpm.dnf.v0"
)]
trait Rpm {
    #[zbus(name = "upgrade")]
    fn upgrade(&self, specs: &[&str], options: Options<'_>) -> zbus::Result<()>;
}

#[proxy(interface = "org.rpm.dnf.v0.Goal", default_service = "org.rpm.dnf.v0")]
trait Goal {
    #[zbus(name = "resolve")]
    fn resolve(&self, options: Options<'_>) -> zbus::Result<(Vec<RawItem>, u32)>;
    #[zbus(name = "get_transaction_problems_string")]
    fn get_transaction_problems_string(&self) -> zbus::Result<Vec<String>>;
    #[zbus(name = "do_transaction")]
    fn do_transaction(&self, options: Options<'_>) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.rpm.dnf.v0.History",
    default_service = "org.rpm.dnf.v0"
)]
trait History {
    #[zbus(name = "list")]
    fn list(&self, options: Options<'_>) -> zbus::Result<Vec<Attributes>>;
}

#[proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Logind {
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
}

const POLKIT_ALLOW_INTERACTION: u32 = 1;
const CANCELLATION_ID: &str = "system-updater";

#[proxy(
    interface = "org.freedesktop.PolicyKit1.Authority",
    default_service = "org.freedesktop.PolicyKit1",
    default_path = "/org/freedesktop/PolicyKit1/Authority"
)]
trait Polkit {
    fn check_authorization(
        &self,
        subject: (&str, Options<'_>),
        action: &str,
        details: HashMap<&str, &str>,
        flags: u32,
        cancellation_id: &str,
    ) -> zbus::Result<(bool, bool, HashMap<String, String>)>;
    fn cancel_check_authorization(&self, cancellation_id: &str) -> zbus::Result<()>;
}

pub async fn restart_computer(connection: &Connection) -> zbus::Result<()> {
    LogindProxy::new(connection).await?.reboot(true).await
}

/// When packages were last upgraded by any tool, in Unix time.
pub async fn last_upgrade(connection: &Connection) -> zbus::Result<Option<i64>> {
    // Only the history is needed, so skip loading packages.
    let session = Session::open_with(
        connection,
        Options::from([
            ("load_system_repo", false.into()),
            ("load_available_repos", false.into()),
        ]),
    )
    .await?;
    let options = Options::from([("limit", 100i64.into())]);
    let history = HistoryProxy::new(connection, &session.path)
        .await?
        .list(options)
        .await;
    session.close().await?;
    // Newest first.
    Ok(history?
        .iter()
        .find(|t| has_upgrades(t))
        .map(|t| number(&t["end"]) as i64))
}

fn has_upgrades(transaction: &Attributes) -> bool {
    transaction.contains_key("end")
        && matches!(transaction.get("upgraded").map(|v| &**v), Some(Variant::Array(list)) if !list.is_empty())
}

/// One package change from `Goal.resolve`.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Empty when the package is skipped.
    pub action: String,
    /// Why the package cannot be upgraded, such as "conflict".
    pub skipped: Option<String>,
    pub name: String,
    /// As signals name it, such as `libcurl-0:8.21.0-13.fc45.x86_64`.
    pub nevra: String,
    pub evr: String,
    pub arch: String,
    pub download_size: u64,
}

impl Item {
    fn from_raw((kind, action, _, attributes, package): RawItem) -> Self {
        let text = |key| text(&package, key);
        Self {
            action,
            skipped: (kind == "Skipped").then(|| self::text(&attributes, "reason_skipped")),
            name: text("name"),
            nevra: text("full_nevra"),
            evr: text("evr"),
            arch: text("arch"),
            download_size: package.get("download_size").map_or(0, number),
        }
    }

    /// Whether this puts a package on the system, rather than taking one off.
    pub fn is_inbound(&self) -> bool {
        matches!(
            self.action.as_str(),
            "Install" | "Upgrade" | "Downgrade" | "Reinstall"
        )
    }
}

fn text(from: &Attributes, key: &str) -> String {
    match from.get(key).map(|v| &**v) {
        Some(Variant::Str(text)) => text.to_string(),
        _ => String::new(),
    }
}

fn check((success, error): (bool, String)) -> zbus::Result<()> {
    if success {
        Ok(())
    } else {
        Err(zbus::Error::Failure(error))
    }
}

fn number(value: &OwnedVariant) -> u64 {
    match **value {
        Variant::U64(n) => n,
        Variant::I64(n) => n.try_into().unwrap_or(0),
        Variant::U32(n) => n.into(),
        Variant::I32(n) => n.try_into().unwrap_or(0),
        _ => 0,
    }
}

#[derive(Debug)]
pub struct Plan {
    pub items: Vec<Item>,
    /// 0 is fine, 1 has warnings, 2 failed.
    pub result: u32,
    pub problems: Vec<String>,
}

#[derive(Clone)]
pub struct Session {
    connection: Connection,
    pub path: OwnedObjectPath,
}

impl Session {
    pub async fn open(connection: &Connection) -> zbus::Result<Self> {
        Self::open_with(connection, Options::new()).await
    }

    async fn open_with(connection: &Connection, options: Options<'_>) -> zbus::Result<Self> {
        let path = SessionManagerProxy::new(connection)
            .await?
            .open_session(options)
            .await?;
        Ok(Self {
            connection: connection.clone(),
            path,
        })
    }

    pub async fn close(self) -> zbus::Result<bool> {
        SessionManagerProxy::new(&self.connection)
            .await?
            .close_session(&self.path)
            .await
    }

    /// Every signal the daemon sends. Pass each one to [`Session::owns`].
    pub async fn signals(&self) -> zbus::Result<MessageStream> {
        let rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .sender(SERVICE)
            .path_namespace(MANAGER_PATH)
            .build()?;
        MessageStream::for_match_rule(rule, &self.connection, NonZero::new(4096)).await
    }

    /// Whether a signal is about this session: its first argument says which.
    pub fn owns(&self, signal: &Message) -> bool {
        signal
            .body()
            .deserialize::<zbus::Structure>()
            .ok()
            .and_then(|body| match body.fields().first() {
                Some(Variant::ObjectPath(path)) => Some(path.as_str() == self.path.as_str()),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// Mark cached repository data as old, like `--refresh`.
    pub async fn expire_cache(&self) -> zbus::Result<()> {
        // The daemon creates its cache on first use by copying the system's, which may
        // be old. `clean` fails before that, so make the copy first and then expire it.
        let first_use = matches!(Path::new(CACHE_DIR).try_exists(), Ok(false));
        if first_use {
            self.read_repos().await?;
        }
        let base = BaseProxy::new(&self.connection, &self.path).await?;
        check(base.clean("expire-cache").await?)?;
        if first_use {
            // Forget what was just loaded, so the next read fetches it again.
            check(base.reset().await?)?;
        }
        Ok(())
    }

    /// Load repositories. New signing keys are refused: when it may ask, the daemon asks for
    /// a password before it shows whose key it is. A repository that fails is left out, and
    /// only a `download_end` signal says so.
    pub async fn read_repos(&self) -> zbus::Result<()> {
        let base = BaseProxy::new(&self.connection, &self.path).await?;
        if base.read_all_repos().await? {
            Ok(())
        } else {
            Err(zbus::Error::Failure(
                "The package lists could not be downloaded. Check the network connection.".into(),
            ))
        }
    }

    /// Plan an upgrade of everything, without removing packages to make it fit.
    pub async fn plan_upgrade(&self) -> zbus::Result<Plan> {
        RpmProxy::new(&self.connection, &self.path)
            .await?
            .upgrade(&[], Options::new())
            .await?;
        let goal = GoalProxy::new(&self.connection, &self.path).await?;
        let options = Options::from([("allow_erasing", false.into())]);
        let (items, result) = goal.resolve(options).await?;
        let problems = if result == 0 {
            Vec::new()
        } else {
            goal.get_transaction_problems_string().await?
        };
        Ok(Plan {
            items: items.into_iter().map(Item::from_raw).collect(),
            result,
            problems,
        })
    }

    /// Download the plan's packages and install nothing. This needs no password.
    pub async fn download(&self) -> zbus::Result<()> {
        self.do_transaction(Options::from([("downloadonly", true.into())]))
            .await
    }

    /// Install the plan, downloading whatever is missing. Polkit asks for the password
    /// unless [`Session::authorize`] just did.
    pub async fn run_plan(&self) -> zbus::Result<()> {
        self.do_transaction(Options::from([("interactive", true.into())]))
            .await
    }

    async fn do_transaction(&self, options: Options<'_>) -> zbus::Result<()> {
        GoalProxy::new(&self.connection, &self.path)
            .await?
            .do_transaction(options)
            .await
    }

    /// Ask for the password now. Polkit remembers it for a few minutes, so the install
    /// does not ask again. Returns whether it was given.
    pub async fn authorize(&self) -> zbus::Result<bool> {
        let name = self.connection.unique_name().map(|n| n.to_string());
        let subject = (
            "system-bus-name",
            Options::from([("name", name.unwrap_or_default().into())]),
        );
        let (authorized, _, _) = PolkitProxy::new(&self.connection)
            .await?
            .check_authorization(
                subject,
                "org.rpm.dnf.v0.rpm.execute_trusted_transaction",
                HashMap::new(),
                POLKIT_ALLOW_INTERACTION,
                CANCELLATION_ID,
            )
            .await?;
        Ok(authorized)
    }

    /// Close the password dialog opened by [`Session::authorize`].
    pub async fn stop_authorizing(&self) -> zbus::Result<()> {
        PolkitProxy::new(&self.connection)
            .await?
            .cancel_check_authorization(CANCELLATION_ID)
            .await
    }

    /// Leave, even while a call is running. The daemon then drops the session by itself.
    /// `close_session` would block it for everyone until the call is done.
    pub async fn abandon(self) -> zbus::Result<()> {
        self.connection.close().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attributes(pairs: Vec<(&str, Variant<'_>)>) -> Attributes {
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.try_to_owned().unwrap()))
            .collect()
    }

    /// Shapes copied from dnf5daemon-server 5.4.10.
    #[test]
    fn reads_upgrades_and_skipped_packages() {
        let package = || {
            attributes(vec![
                ("name", "libcurl".into()),
                ("evr", "8.21.0-13.fc45".into()),
                ("arch", "x86_64".into()),
                ("download_size", 495788u64.into()),
            ])
        };
        let raw = |kind: &str, action: &str, extra| {
            (kind.into(), action.into(), String::new(), extra, package())
        };

        let upgrade = Item::from_raw(raw("Package", "Upgrade", Attributes::new()));
        assert!(upgrade.is_inbound());
        assert_eq!(
            (upgrade.name.as_str(), upgrade.download_size),
            ("libcurl", 495788)
        );
        assert_eq!(upgrade.skipped, None);

        let reason = attributes(vec![("reason_skipped", "conflict".into())]);
        let skipped = Item::from_raw(raw("Skipped", "", reason));
        assert!(!skipped.is_inbound());
        assert_eq!(skipped.skipped.as_deref(), Some("conflict"));
    }
}
