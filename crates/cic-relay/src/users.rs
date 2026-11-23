//! CIC accounts ("known users", plan section 10.2): plain users and admins in one file,
//! `users.json`, with the CIC-wide sign-up code. An account records how it was made, carries the
//! user's time display settings, an admin-made reset code (as a digest), and its Hardpoint
//! connection state for the fleet port.
//!
//! On first start after the update, `admins.json` is migrated: each admin becomes a user with
//! `admin: true`, the same id and time settings, and the old file is kept as
//! `admins.json.migrated`.

use std::io;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use fleet_proto::PublicKey;
use fleet_proto::card::is_handle;
use fleet_proto::invite::{connect_token_digest, new_connect_token};
use serde::{Deserialize, Serialize};

use crate::clock::{HOUR_MS, MINUTE_MS};
use crate::codes::Codes;
use crate::store::Store;
use crate::token;
use crate::tz::TimePrefs;

pub const USERS_FILE: &str = "users.json";
pub const OLD_ADMINS_FILE: &str = "admins.json";
pub const SCHEMA_VERSION: u32 = 2;
/// How long an admin's reset code works.
pub const RESET_MS: i64 = 10 * MINUTE_MS;
/// How long the first code of an admin-added account works.
pub const FIRST_CODE_MS: i64 = 24 * HOUR_MS;
/// How long a Hardpoint connection code, and the binding it makes, last.
pub const CONNECT_MS: i64 = 12 * HOUR_MS;

/// How an account came to be, so an admin can see what one code generation brought in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Via {
    /// The first admin, from the setup code.
    Setup,
    /// An admin from before accounts, carried over from `admins.json`.
    Migrated,
    CicCode {
        generation: u32,
    },
    EventCode {
        event: String,
        generation: u32,
    },
    /// Added by the admin with this user id.
    Admin {
        by: String,
    },
}

/// A one-time code an admin hands over. During its window the login page takes it instead of
/// the password and goes straight to choosing a new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetCode {
    pub digest: String,
    pub by: String,
    pub created_ms: i64,
    pub expires_ms: i64,
}

/// A connection code for Hardpoint: a 256-bit token pasted inside the `cic://` string, stored
/// only as its SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectCode {
    pub digest: String,
    pub issued_ms: i64,
    pub expires_ms: i64,
    /// Kept after the first `connect`, so the same token is refused as spent, not unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent_ms: Option<i64>,
}

impl ConnectCode {
    pub fn matches(&self, token: &str) -> bool {
        token::ct_eq(self.digest.as_bytes(), connect_digest(token).as_bytes())
    }
}

/// How a connection token is stored: fleet-proto's SHA-256 digest, as base64url.
pub fn connect_digest(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(connect_token_digest(token))
}

/// The fleet key bound to the account by a spent connection code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub key: PublicKey,
    pub bound_ms: i64,
    /// When the code that made it expires.
    pub expires_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardpoint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<ConnectCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<Binding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub username: String,
    /// Shown on fleet cards; unique in the CIC, ignoring case.
    pub handle: String,
    /// argon2id in the PHC string form; empty until an admin-added user chooses a password.
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub admin: bool,
    /// A revoked account cannot sign in or connect.
    #[serde(default)]
    pub revoked: bool,
    pub created_ms: i64,
    pub via: Via,
    #[serde(default)]
    pub time: TimePrefs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<ResetCode>,
    #[serde(default)]
    pub hardpoint: Hardpoint,
}

impl User {
    pub fn reset_live(&self, now_ms: i64) -> bool {
        self.reset.as_ref().is_some_and(|r| now_ms < r.expires_ms)
    }

    pub fn binding_live(&self, now_ms: i64) -> Option<&Binding> {
        self.hardpoint
            .binding
            .as_ref()
            .filter(|b| now_ms < b.expires_ms)
    }

    /// Drops the connection code and the binding. The fleet port must drop the live
    /// connection too: see [`crate::relay::Relay::unbind`].
    pub fn unbind(&mut self) -> bool {
        let had = self.hardpoint != Hardpoint::default();
        self.hardpoint = Hardpoint::default();
        had
    }

    /// A new connection code, cancelling the old one and the binding; returns the token, which
    /// is shown once and never stored. It, and the binding it makes, last [`CONNECT_MS`].
    pub fn issue_connect_code(&mut self, now_ms: i64) -> io::Result<String> {
        let secret = new_connect_token().map_err(|e| io::Error::other(e.to_string()))?;
        self.hardpoint = Hardpoint {
            connect: Some(ConnectCode {
                digest: connect_digest(&secret),
                issued_ms: now_ms,
                expires_ms: now_ms + CONNECT_MS,
                spent_ms: None,
            }),
            binding: None,
        };
        Ok(secret)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsersFile {
    pub schema_version: u32,
    pub users: Vec<User>,
    /// The CIC-wide sign-up code.
    #[serde(default)]
    pub cic_code: Codes,
}

impl Default for UsersFile {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            users: Vec::new(),
            cic_code: Codes::default(),
        }
    }
}

impl UsersFile {
    pub fn by_name(&self, username: &str) -> Option<&User> {
        self.users.iter().find(|u| u.username == username)
    }

    pub fn by_id(&self, id: &str) -> Option<&User> {
        self.users.iter().find(|u| u.id == id)
    }

    pub fn by_id_mut(&mut self, id: &str) -> Option<&mut User> {
        self.users.iter_mut().find(|u| u.id == id)
    }

    /// The account whose connection code `token` is, spent or not.
    pub fn by_connect_token(&self, token: &str) -> Option<&User> {
        self.users.iter().find(|u| {
            u.hardpoint
                .connect
                .as_ref()
                .is_some_and(|c| c.matches(token))
        })
    }

    /// The account `key` is bound to, live or expired.
    pub fn bound_to(&self, key: &PublicKey) -> Option<&User> {
        self.users
            .iter()
            .find(|u| u.hardpoint.binding.as_ref().is_some_and(|b| b.key == *key))
    }

    pub fn handle_taken(&self, handle: &str, except: Option<&str>) -> bool {
        self.users
            .iter()
            .any(|u| Some(u.id.as_str()) != except && u.handle.eq_ignore_ascii_case(handle))
    }

    /// Admins who can still sign in.
    pub fn live_admins(&self) -> usize {
        self.users.iter().filter(|u| u.admin && !u.revoked).count()
    }

    pub fn has_admin(&self) -> bool {
        self.users.iter().any(|u| u.admin)
    }

    /// A new account, checked for a free username and handle; the caller pushes it.
    pub fn new_user(
        &self,
        username: String,
        handle: Option<&str>,
        hash: String,
        via: Via,
        now_ms: i64,
    ) -> Result<User, String> {
        if self.by_name(&username).is_some() {
            return Err("That username is taken.".to_owned());
        }
        let handle = handle_or_username(handle, &username)?;
        if self.handle_taken(&handle, None) {
            return Err("That handle is taken.".to_owned());
        }
        let id = loop {
            let id = format!(
                "u-{}",
                token::code(2)
                    .map_err(|e| e.to_string())?
                    .to_ascii_lowercase()
            );
            if self.by_id(&id).is_none() {
                break id;
            }
        };
        Ok(User {
            id,
            username,
            handle,
            hash,
            admin: false,
            revoked: false,
            created_ms: now_ms,
            via,
            time: TimePrefs::default(),
            reset: None,
            hardpoint: Hardpoint::default(),
        })
    }
}

/// The handle typed, else the username; checked as a card handle.
pub fn handle_or_username(handle: Option<&str>, username: &str) -> Result<String, String> {
    let handle = handle.map(str::trim).filter(|h| !h.is_empty());
    let handle = handle.unwrap_or(username);
    if is_handle(handle) {
        Ok(handle.to_owned())
    } else {
        Err("A handle is 1 to 40 characters, without < or >.".to_owned())
    }
}

/// How an account came to be, without the details: the Accounts page's "Came in by" filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViaKind {
    Setup,
    Migrated,
    CicCode,
    EventCode,
    Admin,
}

impl ViaKind {
    pub const ALL: [Self; 5] = [
        Self::Setup,
        Self::Migrated,
        Self::CicCode,
        Self::EventCode,
        Self::Admin,
    ];

    pub fn of(via: &Via) -> Self {
        match via {
            Via::Setup => Self::Setup,
            Via::Migrated => Self::Migrated,
            Via::CicCode { .. } => Self::CicCode,
            Via::EventCode { .. } => Self::EventCode,
            Via::Admin { .. } => Self::Admin,
        }
    }

    /// The query value.
    pub fn key(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Migrated => "migrated",
            Self::CicCode => "cic",
            Self::EventCode => "event",
            Self::Admin => "admin",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Setup => "Setup code",
            Self::Migrated => "Admin from before accounts",
            Self::CicCode => "CIC code",
            Self::EventCode => "Event code",
            Self::Admin => "Added by an admin",
        }
    }
}

/// The Accounts page's search and filters, from its query string. A value it does not know
/// means "any".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountFilter {
    /// Part of the username or handle, any case.
    pub q: String,
    pub admin: Option<bool>,
    pub revoked: Option<bool>,
    pub via: Option<ViaKind>,
    /// A live Hardpoint binding.
    pub hardpoint: Option<bool>,
}

impl AccountFilter {
    pub fn from_query(get: impl Fn(&str) -> Option<String>) -> Self {
        let yes_no = |name: &str, yes: &str, no: &str| match get(name).as_deref() {
            Some(v) if v == yes => Some(true),
            Some(v) if v == no => Some(false),
            _ => None,
        };
        Self {
            q: get("q")
                .map(|q| q.trim().chars().take(64).collect())
                .unwrap_or_default(),
            admin: yes_no("admin", "yes", "no"),
            revoked: yes_no("status", "revoked", "active"),
            via: get("via").and_then(|v| ViaKind::ALL.into_iter().find(|k| k.key() == v)),
            hardpoint: yes_no("hardpoint", "yes", "no"),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn matches(&self, user: &User, now_ms: i64) -> bool {
        let q = self.q.to_lowercase();
        let found = q.is_empty()
            || user.username.to_lowercase().contains(&q)
            || user.handle.to_lowercase().contains(&q);
        found
            && self.admin.is_none_or(|a| user.admin == a)
            && self.revoked.is_none_or(|r| user.revoked == r)
            && self.via.is_none_or(|v| ViaKind::of(&user.via) == v)
            && self
                .hardpoint
                .is_none_or(|h| user.binding_live(now_ms).is_some() == h)
    }
}

/// An admin as `admins.json` held them before accounts.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OldAdmin {
    id: String,
    username: String,
    hash: String,
    created_ms: i64,
    #[serde(default)]
    time: TimePrefs,
}

#[derive(Debug, Deserialize)]
struct OldAdminsFile {
    admins: Vec<OldAdmin>,
}

fn migrate(old: OldAdminsFile) -> UsersFile {
    let users = old
        .admins
        .into_iter()
        .map(|a| User {
            handle: a.username.clone(),
            id: a.id,
            username: a.username,
            hash: a.hash,
            admin: true,
            revoked: false,
            created_ms: a.created_ms,
            via: Via::Migrated,
            time: a.time,
            reset: None,
            hardpoint: Hardpoint::default(),
        })
        .collect();
    UsersFile {
        users,
        ..UsersFile::default()
    }
}

/// Reads `users.json`, migrating `admins.json` into it on the first start after the update.
/// Pending admin invites are not carried over: an admin adds users from the Accounts page now.
pub fn load(store: &Store) -> io::Result<UsersFile> {
    if let Some(file) = store.read::<UsersFile>(USERS_FILE)? {
        // A start that stopped between the two steps below.
        if store.exists(OLD_ADMINS_FILE) {
            store.archive(OLD_ADMINS_FILE)?;
        }
        return Ok(file);
    }
    let Some(old) = store.read::<OldAdminsFile>(OLD_ADMINS_FILE)? else {
        return Ok(UsersFile::default());
    };
    let file = migrate(old);
    store.write(USERS_FILE, &file)?;
    store.archive(OLD_ADMINS_FILE)?;
    tracing::info!(
        "migrated {} admins from {OLD_ADMINS_FILE} into {USERS_FILE}",
        file.users.len()
    );
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tz::ClockStyle;

    #[test]
    fn admins_migrate_into_users_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        std::fs::write(
            dir.path().join(OLD_ADMINS_FILE),
            r#"{"schemaVersion":1,"admins":[{"id":"a-k7qm","username":"ops","hash":"$argon2id$x","createdMs":5,"time":{"timeZone":"America/Denver","clock":"12h"}},{"id":"a-2hxp","username":"second","hash":"$argon2id$y","createdMs":6}],"invites":[]}"#,
        )
        .unwrap();
        let file = load(&store).unwrap();
        assert_eq!(file.users.len(), 2);
        let ops = &file.users[0];
        assert_eq!((ops.id.as_str(), ops.username.as_str()), ("a-k7qm", "ops"));
        assert!(ops.admin && !ops.revoked);
        assert_eq!(ops.hash, "$argon2id$x");
        assert_eq!(ops.time.time_zone.as_deref(), Some("America/Denver"));
        assert_eq!(ops.time.clock, ClockStyle::H12);
        assert_eq!(ops.via, Via::Migrated);
        assert_eq!(file.users[1].time, TimePrefs::default());
        assert!(!store.exists(OLD_ADMINS_FILE));
        assert!(dir.path().join("admins.json.migrated").exists());
        assert_eq!(
            store.read::<UsersFile>(USERS_FILE).unwrap(),
            Some(file.clone())
        );
        // Again: users.json is read as it is.
        assert_eq!(load(&store).unwrap(), file);
    }

    #[test]
    fn new_users_need_a_free_username_and_handle() {
        let mut f = UsersFile::default();
        let a = f
            .new_user("vega".into(), None, String::new(), Via::Setup, 0)
            .unwrap();
        assert_eq!(a.handle, "vega");
        assert!(a.id.starts_with("u-"));
        f.users.push(a);
        assert!(
            f.new_user("vega".into(), None, String::new(), Via::Setup, 0)
                .is_err()
        );
        assert!(
            f.new_user("rho".into(), Some("VEGA"), String::new(), Via::Setup, 0)
                .is_err()
        );
        assert!(
            f.new_user("rho".into(), Some("<b>"), String::new(), Via::Setup, 0)
                .is_err()
        );
        assert!(
            f.new_user(
                "rho".into(),
                Some(" Rho Lead "),
                String::new(),
                Via::Setup,
                0
            )
            .is_ok_and(|u| u.handle == "Rho Lead")
        );
    }

    #[test]
    fn accounts_are_searched_and_filtered() {
        let mut f = UsersFile::default();
        let mut add = |name: &str, handle: &str, via: Via| {
            let u = f
                .new_user(name.into(), Some(handle), String::new(), via, 0)
                .unwrap();
            f.users.push(u);
        };
        add("vega", "Vega Lead", Via::Setup);
        add("rho", "Rho", Via::Migrated);
        add("kite", "Kite", Via::CicCode { generation: 1 });
        add(
            "orbit",
            "Polaris Gunner",
            Via::EventCode {
                event: "e-1".into(),
                generation: 1,
            },
        );
        add("mira", "Mira", Via::Admin { by: "x".into() });
        f.users[0].admin = true;
        f.users[1].admin = true;
        f.users[2].revoked = true;
        f.users[4].hardpoint.binding = Some(Binding {
            key: fleet_proto::Identity::from_seed([1; 32]).public(),
            bound_ms: 0,
            expires_ms: 100,
        });
        let pick = |query: &[(&str, &str)], now: i64| -> Vec<String> {
            let filter = AccountFilter::from_query(|k| {
                query
                    .iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| (*v).to_owned())
            });
            f.users
                .iter()
                .filter(|u| filter.matches(u, now))
                .map(|u| u.username.clone())
                .collect()
        };
        let all = ["vega", "rho", "kite", "orbit", "mira"];
        assert_eq!(pick(&[], 0), all);
        assert!(AccountFilter::from_query(|_| None).is_empty());
        // Unknown values mean any.
        assert_eq!(
            pick(&[("admin", "maybe"), ("via", "x"), ("status", "")], 0),
            all
        );

        assert_eq!(pick(&[("q", "VEG")], 0), ["vega"]);
        assert_eq!(pick(&[("q", " polaris ")], 0), ["orbit"]);
        assert_eq!(pick(&[("q", "i")], 0), ["kite", "orbit", "mira"]);
        assert!(pick(&[("q", "zzz")], 0).is_empty());

        assert_eq!(pick(&[("admin", "yes")], 0), ["vega", "rho"]);
        assert_eq!(pick(&[("admin", "no")], 0), ["kite", "orbit", "mira"]);
        assert_eq!(pick(&[("status", "revoked")], 0), ["kite"]);
        assert_eq!(
            pick(&[("status", "active")], 0),
            ["vega", "rho", "orbit", "mira"]
        );
        for (via, who) in [
            ("setup", "vega"),
            ("migrated", "rho"),
            ("cic", "kite"),
            ("event", "orbit"),
            ("admin", "mira"),
        ] {
            assert_eq!(pick(&[("via", via)], 0), [who], "{via}");
        }
        assert_eq!(pick(&[("hardpoint", "yes")], 0), ["mira"]);
        assert_eq!(pick(&[("hardpoint", "no")], 0).len(), 4);
        // An expired binding is not connected.
        assert!(pick(&[("hardpoint", "yes")], 100).is_empty());

        assert_eq!(pick(&[("q", "a"), ("admin", "yes")], 0), ["vega"]);
        assert_eq!(
            pick(
                &[
                    ("q", "i"),
                    ("admin", "no"),
                    ("status", "active"),
                    ("via", "admin"),
                    ("hardpoint", "yes")
                ],
                0
            ),
            ["mira"]
        );
        assert!(pick(&[("admin", "yes"), ("status", "revoked")], 0).is_empty());
    }

    #[test]
    fn a_connection_code_is_stored_as_a_digest_and_replaces_the_binding() {
        let mut f = UsersFile::default();
        let mut u = f
            .new_user("vega".into(), None, String::new(), Via::Setup, 0)
            .unwrap();
        u.hardpoint.binding = Some(Binding {
            key: fleet_proto::Identity::from_seed([1; 32]).public(),
            bound_ms: 0,
            expires_ms: CONNECT_MS,
        });
        assert!(u.binding_live(CONNECT_MS - 1).is_some());
        assert!(u.binding_live(CONNECT_MS).is_none());
        let secret = u.issue_connect_code(100).unwrap();
        assert_eq!(secret.len(), 43, "256 bits");
        let code = u.hardpoint.connect.clone().unwrap();
        assert_eq!(code.digest, token::digest(&secret));
        assert!(code.matches(&secret) && !code.matches(&"x".repeat(43)));
        assert!(fleet_proto::invite::is_connect_token(&secret));
        assert_eq!(code.expires_ms, 100 + CONNECT_MS);
        assert!(u.hardpoint.binding.is_none());
        assert!(u.unbind());
        assert!(!u.unbind());
        f.users.push(u);
        assert!(!serde_json::to_string(&f).unwrap().contains(&secret));
    }
}
