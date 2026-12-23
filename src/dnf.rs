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

#[proxy(
    interface = "org.rpm.dnf.v0.rpm.Repo",
    default_service = "org.rpm.dnf.v0"
)]
trait Repo {
    #[zbus(name = "confirm_key")]
    fn confirm_key(&self, key_id: &str, confirmed: bool) -> zbus::Result<()>;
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

/// One package change from `Goal.resolve`.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Empty when the package is skipped.
    pub action: String,
    /// Why the package cannot be upgraded, such as "conflict".
    pub skipped: Option<String>,
    pub name: String,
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

pub struct Session {
    connection: Connection,
    pub path: OwnedObjectPath,
}

impl Session {
    pub async fn open(connection: &Connection) -> zbus::Result<Self> {
        let path = SessionManagerProxy::new(connection)
            .await?
            .open_session(Options::new())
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

    pub async fn read_repos(&self) -> zbus::Result<()> {
        let base = BaseProxy::new(&self.connection, &self.path).await?;
        if base.read_all_repos().await? {
            Ok(())
        } else {
            Err(zbus::Error::Failure("could not load repositories".into()))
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

    /// Download and install the plan. Polkit asks for the password here.
    pub async fn run_plan(&self) -> zbus::Result<()> {
        GoalProxy::new(&self.connection, &self.path)
            .await?
            .do_transaction(Options::from([("interactive", true.into())]))
            .await
    }

    pub async fn answer_key(&self, key_id: &str, trust: bool) -> zbus::Result<()> {
        RepoProxy::new(&self.connection, &self.path)
            .await?
            .confirm_key(key_id, trust)
            .await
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
