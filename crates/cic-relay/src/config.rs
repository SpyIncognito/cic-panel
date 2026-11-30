//! The relay's settings: a TOML file, with `CIC_*` environment variables over it (the variable
//! wins). Either may be left out, so a container can be set from variables alone. Relative paths
//! are taken from the file's folder, or the current folder without one.
//! Nothing here has a lab default: the hostname is set per server.

use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::Deserialize;
use toml::{Table, Value};

/// A larger config file is not read.
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    server_name: String,
    hostname: String,
    fleet_listen: String,
    admin_listen: String,
    data_dir: PathBuf,
    backup_dir: PathBuf,
    #[serde(default)]
    invite_port: Option<u16>,
    #[serde(default)]
    max_accounts: Option<u32>,
    #[serde(default)]
    signups_per_hour: Option<u32>,
    #[serde(default)]
    live_streams: Option<u32>,
    #[serde(default)]
    ended_event_days: Option<u32>,
    #[serde(default)]
    portal_url: Option<String>,
    #[serde(default)]
    tls: Option<RawTls>,
    #[serde(default)]
    admin: RawAdmin,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAdmin {
    #[serde(default)]
    behind_tls_proxy: bool,
    #[serde(default)]
    trusted_proxy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTls {
    cert: PathBuf,
    key: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Port,
    Bool,
    Count,
}

/// An environment variable that sets one config key.
struct EnvKey {
    var: &'static str,
    /// The `[section]` the key is in, if any.
    section: Option<&'static str>,
    key: &'static str,
    required: bool,
    kind: Kind,
}

const fn env_key(var: &'static str, key: &'static str, required: bool, kind: Kind) -> EnvKey {
    EnvKey {
        var,
        section: None,
        key,
        required,
        kind,
    }
}

const fn env_in(var: &'static str, section: &'static str, key: &'static str, kind: Kind) -> EnvKey {
    EnvKey {
        var,
        section: Some(section),
        key,
        required: false,
        kind,
    }
}

/// Every key a variable can set. An empty variable counts as unset.
const ENV_KEYS: &[EnvKey] = &[
    env_key("CIC_SERVER_NAME", "server_name", true, Kind::Text),
    env_key("CIC_INVITE_HOST", "hostname", true, Kind::Text),
    env_key("CIC_INVITE_PORT", "invite_port", false, Kind::Port),
    env_key("CIC_MAX_ACCOUNTS", "max_accounts", false, Kind::Count),
    env_key(
        "CIC_SIGNUPS_PER_HOUR",
        "signups_per_hour",
        false,
        Kind::Count,
    ),
    env_key("CIC_LIVE_STREAMS", "live_streams", false, Kind::Count),
    env_key(
        "CIC_ENDED_EVENT_DAYS",
        "ended_event_days",
        false,
        Kind::Count,
    ),
    env_key("CIC_PORTAL_URL", "portal_url", false, Kind::Text),
    env_key("CIC_FLEET_LISTEN", "fleet_listen", true, Kind::Text),
    env_key("CIC_ADMIN_LISTEN", "admin_listen", true, Kind::Text),
    env_key("CIC_DATA_DIR", "data_dir", true, Kind::Text),
    env_key("CIC_BACKUP_DIR", "backup_dir", true, Kind::Text),
    env_in("CIC_TLS_CERT", "tls", "cert", Kind::Text),
    env_in("CIC_TLS_KEY", "tls", "key", Kind::Text),
    env_in(
        "CIC_BEHIND_TLS_PROXY",
        "admin",
        "behind_tls_proxy",
        Kind::Bool,
    ),
    env_in("CIC_TRUSTED_PROXY", "admin", "trusted_proxy", Kind::Text),
];

/// Sets the keys whose variables are set, naming any value of the wrong kind.
fn overlay_env(
    table: &mut Table,
    env: &dyn Fn(&str) -> Option<String>,
    problems: &mut Vec<String>,
) {
    for k in ENV_KEYS {
        let Some(text) = env(k.var).filter(|v| !v.is_empty()) else {
            continue;
        };
        let value = match k.kind {
            Kind::Text => Value::String(text),
            Kind::Port => match text.parse::<u16>() {
                Ok(port) => Value::Integer(port.into()),
                Err(_) => {
                    problems.push(format!("{} {text:?} is not a port", k.var));
                    continue;
                }
            },
            Kind::Count => match text.parse::<u32>() {
                Ok(n) => Value::Integer(n.into()),
                Err(_) => {
                    problems.push(format!("{} {text:?} is not a whole number", k.var));
                    continue;
                }
            },
            Kind::Bool => match text.to_ascii_lowercase().as_str() {
                "true" | "1" => Value::Boolean(true),
                "false" | "0" => Value::Boolean(false),
                _ => {
                    problems.push(format!("{} {text:?} is not true or false", k.var));
                    continue;
                }
            },
        };
        let target = match k.section {
            None => Some(&mut *table),
            Some(section) => table
                .entry(section)
                .or_insert_with(|| Value::Table(Table::new()))
                .as_table_mut(),
        };
        match target {
            Some(t) => {
                t.insert(k.key.to_owned(), value);
            }
            None => problems.push(format!(
                "{} needs [{}] to be a table",
                k.var,
                k.section.unwrap_or_default()
            )),
        }
    }
    // Named here, and the half-set section dropped, so the other checks still run.
    if let Some(Value::Table(tls)) = table.get("tls")
        && tls.contains_key("cert") != tls.contains_key("key")
    {
        problems.push("tls needs both cert and key (CIC_TLS_CERT and CIC_TLS_KEY)".to_owned());
        table.remove("tls");
    }
    for k in ENV_KEYS.iter().filter(|k| k.required) {
        if !table.contains_key(k.key) {
            problems.push(format!(
                "{} is not set: set {} or put it in the config file",
                k.key, k.var
            ));
        }
    }
}

/// A trusted proxy: one address, or a network of them (`address/prefix`) when the proxy's
/// address is not known in advance. Every address in it may set `X-Forwarded-*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyNet {
    addr: IpAddr,
    prefix: u8,
}

fn ip_bits(ip: IpAddr) -> (u128, u8) {
    match ip {
        IpAddr::V4(a) => (u32::from(a).into(), 32),
        IpAddr::V6(a) => (u128::from(a), 128),
    }
}

/// The bits below a `prefix`-bit network part in a `width`-bit address.
fn host_mask(prefix: u8, width: u8) -> u128 {
    1u128
        .checked_shl(u32::from(width - prefix))
        .map_or(u128::MAX, |b| b - 1)
}

impl ProxyNet {
    pub fn contains(&self, ip: IpAddr) -> bool {
        // A dual-stack listener reports IPv4 peers as IPv4-mapped IPv6 addresses.
        let ip = ip.to_canonical();
        if ip.is_ipv4() != self.addr.is_ipv4() {
            return false;
        }
        let (net, width) = ip_bits(self.addr);
        let (bits, _) = ip_bits(ip);
        bits & !host_mask(self.prefix, width) == net
    }
}

impl FromStr for ProxyNet {
    type Err = ();

    /// An address, or `address/prefix` with no host bits set; `/0` (everyone) is refused.
    fn from_str(s: &str) -> Result<Self, ()> {
        let (addr, prefix) = match s.split_once('/') {
            None => (s, None),
            Some((a, p)) => (a, Some(p)),
        };
        let addr: IpAddr = addr.parse().map_err(|_| ())?;
        let (bits, width) = ip_bits(addr);
        let prefix = match prefix {
            None => width,
            Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => p.parse().map_err(|_| ())?,
            Some(_) => return Err(()),
        };
        if prefix == 0 || prefix > width || bits & host_mask(prefix, width) != 0 {
            return Err(());
        }
        Ok(Self { addr, prefix })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsFiles {
    /// PEM certificate chain, leaf first.
    pub cert: PathBuf,
    /// PEM private key.
    pub key: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Shown to members when they connect.
    pub server_name: String,
    /// The one name invites carry. It follows the server from host to host, so invites stay
    /// valid when it moves.
    pub hostname: String,
    pub fleet_listen: SocketAddr,
    pub admin_listen: SocketAddr,
    pub data_dir: PathBuf,
    pub backup_dir: PathBuf,
    /// A provided certificate; without one the relay makes a self-signed one for `hostname`.
    pub tls: Option<TlsFiles>,
    /// The fleet port invites carry, when members reach it on another port than
    /// `fleet_listen`'s (a port forward or a route).
    pub invite_port: u16,
    /// Accounts the CIC holds at most; sign-up stops at it. Admins can still add users.
    pub max_accounts: usize,
    /// New accounts one address may sign up in an hour.
    pub signups_per_hour: usize,
    /// Live page streams open at once, over every account.
    pub live_streams: usize,
    /// Days an event is kept after its end (start plus length); then all its data is deleted.
    pub ended_event_days: u32,
    /// The portal's public address, without a trailing `/`, for the connection string; unset,
    /// it comes from the request the code is made on.
    pub portal_url: Option<String>,
    pub admin: AdminSettings,
}

/// The longest `portal_url` taken, so a connection string stays within fleet-proto's cap.
pub const MAX_PORTAL_URL: usize = 200;

/// `https://host[:port][/path]` or `http://...`, plain characters only, no query or fragment;
/// returned without a trailing `/`.
pub fn portal_url(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches('/');
    let rest = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))?;
    let host = rest.split('/').next().unwrap_or_default();
    let plain = text.len() <= MAX_PORTAL_URL
        && !host.is_empty()
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~/:[]%".contains(&b));
    plain.then(|| text.to_owned())
}

/// The account cap when none is set.
pub const DEFAULT_MAX_ACCOUNTS: u32 = 1000;
/// New accounts one address may sign up in an hour, when none is set.
pub const DEFAULT_SIGNUPS_PER_HOUR: u32 = 50;
pub const SIGNUPS_PER_HOUR: std::ops::RangeInclusive<u32> = 1..=1000;
/// Live page streams at once when none is set.
pub const DEFAULT_LIVE_STREAMS: u32 = 200;
pub const DEFAULT_ENDED_EVENT_DAYS: u32 = 7;
pub const ENDED_EVENT_DAYS: std::ops::RangeInclusive<u32> = 1..=365;
pub const LIVE_STREAMS: std::ops::RangeInclusive<u32> = 1..=10_000;

/// How the admin portal is reached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminSettings {
    /// The portal is plain HTTP here but reached through a proxy that terminates TLS: cookies
    /// stay `Secure` and `__Host-` prefixed.
    pub behind_tls_proxy: bool,
    /// The proxy's address or network. `X-Forwarded-Proto`, `X-Forwarded-Host` and
    /// `X-Forwarded-For` are believed only from it.
    pub trusted_proxy: Option<ProxyNet>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{0} is over {MAX_CONFIG_BYTES} bytes")]
    TooLarge(PathBuf),
    #[error("{path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("config problems: {}", .0.join("; "))]
    Invalid(Vec<String>),
}

/// A DNS name (letters, digits, hyphens; dots between labels) or an IP address.
fn is_hostname(s: &str) -> bool {
    if s.parse::<IpAddr>().is_ok() {
        return true;
    }
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    (1..=253).contains(&s.len()) && s.split('.').all(label)
}

fn is_server_name(s: &str) -> bool {
    (1..=40).contains(&s.chars().count())
        && !s.chars().any(|c| c.is_control() || c == '<' || c == '>')
}

impl Config {
    /// Reads the file, if any, with the process's `CIC_*` variables over it.
    pub fn load(path: Option<&Path>) -> Result<Self, ConfigError> {
        let env = |var: &str| std::env::var(var).ok();
        let Some(path) = path else {
            return Self::parse_with_env("", Path::new("."), &env);
        };
        let read_err = |source| ConfigError::Read {
            path: path.to_owned(),
            source,
        };
        let len = fs::metadata(path).map_err(read_err)?.len();
        if len > MAX_CONFIG_BYTES {
            return Err(ConfigError::TooLarge(path.to_owned()));
        }
        let text = fs::read_to_string(path).map_err(read_err)?;
        let base = path.parent().unwrap_or(Path::new("."));
        Self::parse_with_env(&text, base, &env).map_err(|e| match e {
            ConfigError::Parse { source, .. } => ConfigError::Parse {
                path: path.to_owned(),
                source,
            },
            e => e,
        })
    }

    /// Parse and check settings from the file alone; relative paths are taken from `base`.
    pub fn parse(text: &str, base: &Path) -> Result<Self, ConfigError> {
        Self::parse_with_env(text, base, &|_| None)
    }

    /// Parse the file, set the keys `env` has a variable for, and check the result.
    pub fn parse_with_env(
        text: &str,
        base: &Path,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let parse_err = |e| ConfigError::Parse {
            path: PathBuf::new(),
            source: Box::new(e),
        };
        let mut table: Table = toml::from_str(text).map_err(parse_err)?;
        let mut problems = Vec::new();
        overlay_env(&mut table, env, &mut problems);
        if ENV_KEYS
            .iter()
            .any(|k| k.required && !table.contains_key(k.key))
        {
            return Err(ConfigError::Invalid(problems));
        }
        let raw: RawConfig = Value::Table(table).try_into().map_err(parse_err)?;
        Self::check(raw, base, problems)
    }

    fn check(raw: RawConfig, base: &Path, mut problems: Vec<String>) -> Result<Self, ConfigError> {
        if !is_server_name(&raw.server_name) {
            problems.push("server_name must be 1 to 40 characters of plain text".to_owned());
        }
        if !is_hostname(&raw.hostname) {
            problems.push(format!("hostname {:?} is not a host name", raw.hostname));
        }
        let mut addr = |what: &str, text: &str| match text.parse::<SocketAddr>() {
            Ok(a) => Some(a),
            Err(_) => {
                problems.push(format!("{what} {text:?} is not an address:port"));
                None
            }
        };
        let fleet = addr("fleet_listen", &raw.fleet_listen);
        let admin = addr("admin_listen", &raw.admin_listen);
        if let (Some(f), Some(a)) = (fleet, admin)
            && f.port() == a.port()
            && (f.ip() == a.ip() || f.ip().is_unspecified() || a.ip().is_unspecified())
        {
            problems.push("fleet_listen and admin_listen must be different ports".to_owned());
        }
        let resolve = |p: &Path| base.join(p);
        let data_dir = resolve(&raw.data_dir);
        let backup_dir = resolve(&raw.backup_dir);
        for (what, p) in [("data_dir", &raw.data_dir), ("backup_dir", &raw.backup_dir)] {
            if p.as_os_str().is_empty() {
                problems.push(format!("{what} is empty"));
            }
        }
        if backup_dir.starts_with(&data_dir) || data_dir.starts_with(&backup_dir) {
            problems.push("backup_dir and data_dir must be separate folders".to_owned());
        }
        let trusted_proxy = raw.admin.trusted_proxy.as_deref().and_then(|text| {
            let net = text.parse::<ProxyNet>().ok();
            if net.is_none() {
                problems.push(
                    "admin.trusted_proxy must be an IP address or a network (address/prefix)"
                        .to_owned(),
                );
            }
            net
        });
        if raw.admin.behind_tls_proxy && raw.admin.trusted_proxy.is_none() {
            problems.push("admin.behind_tls_proxy needs admin.trusted_proxy".to_owned());
        }
        if raw.invite_port == Some(0) {
            problems.push("invite_port must not be 0".to_owned());
        }
        if raw.max_accounts == Some(0) {
            problems.push("max_accounts must be at least 1".to_owned());
        }
        if raw
            .signups_per_hour
            .is_some_and(|n| !SIGNUPS_PER_HOUR.contains(&n))
        {
            problems.push(format!(
                "signups_per_hour must be {} to {}",
                SIGNUPS_PER_HOUR.start(),
                SIGNUPS_PER_HOUR.end()
            ));
        }
        if raw.live_streams.is_some_and(|n| !LIVE_STREAMS.contains(&n)) {
            problems.push(format!(
                "live_streams must be {} to {}",
                LIVE_STREAMS.start(),
                LIVE_STREAMS.end()
            ));
        }
        if raw
            .ended_event_days
            .is_some_and(|n| !ENDED_EVENT_DAYS.contains(&n))
        {
            problems.push(format!(
                "ended_event_days must be {} to {}",
                ENDED_EVENT_DAYS.start(),
                ENDED_EVENT_DAYS.end()
            ));
        }
        let portal = raw.portal_url.as_deref().map(portal_url);
        if portal.as_ref().is_some_and(Option::is_none) {
            problems.push(format!(
                "portal_url must be an http:// or https:// address of at most {MAX_PORTAL_URL} characters, without a query"
            ));
        }
        let tls = raw.tls.map(|t| TlsFiles {
            cert: resolve(&t.cert),
            key: resolve(&t.key),
        });
        match (fleet, admin) {
            (Some(fleet_listen), Some(admin_listen)) if problems.is_empty() => Ok(Self {
                server_name: raw.server_name,
                hostname: raw.hostname.to_ascii_lowercase(),
                fleet_listen,
                admin_listen,
                data_dir,
                backup_dir,
                tls,
                invite_port: raw.invite_port.unwrap_or(fleet_listen.port()),
                max_accounts: raw.max_accounts.unwrap_or(DEFAULT_MAX_ACCOUNTS) as usize,
                signups_per_hour: raw.signups_per_hour.unwrap_or(DEFAULT_SIGNUPS_PER_HOUR) as usize,
                live_streams: raw.live_streams.unwrap_or(DEFAULT_LIVE_STREAMS) as usize,
                ended_event_days: raw.ended_event_days.unwrap_or(DEFAULT_ENDED_EVENT_DAYS),
                portal_url: portal.flatten(),
                admin: AdminSettings {
                    behind_tls_proxy: raw.admin.behind_tls_proxy,
                    trusted_proxy,
                },
            }),
            _ => Err(ConfigError::Invalid(problems)),
        }
    }
}

/// A starting config for `cic-relay init-config`.
pub const EXAMPLE: &str = r#"# CIC relay settings. Relative paths are from this file's folder.

# Shown to members when they connect.
server_name = "CIC"
# The one host name invites carry. Pick a name that can follow the server to any host, so
# invites stay valid when it moves.
hostname = "localhost"
# The fleet port (TLS), for Hardpoint.
fleet_listen = "127.0.0.1:7443"
# The admin portal, health and metrics (plain HTTP). Keep it private: localhost, a VPN, or
# behind a proxy that terminates TLS (see [admin]).
admin_listen = "127.0.0.1:7444"
# The identity key and the JSON data. Keep it private; it is created user-only.
data_dir = "data"
# Where `cic-relay backup` writes. Not inside data_dir.
backup_dir = "backups"

# A certificate for hostname. Without this section the relay makes a self-signed one in
# data_dir/tls. Members pin the relay's identity key, not the certificate, so renewing it
# breaks no invite.
# [tls]
# cert = "/path/to/fullchain.pem"
# key = "/path/to/privkey.pem"

# Optional. The fleet port invites carry, when members reach it on another port.
# invite_port = 7443

# Optional. The most accounts this CIC holds; sign-up with a code stops there (default 1000).
# max_accounts = 1000

# Optional. New accounts one address may sign up in an hour (1 to 1000, default 50). A public
# host may lower it, so a leaked code fills the CIC more slowly from one address.
# signups_per_hour = 50

# Optional. Live page streams open at once over every account (1 to 10000, default 200). Each
# account may have 3 open, and each address 20.
# live_streams = 200

# Optional. Days an event is kept after it ends (its start plus its length); then the event and
# all its data are deleted (1 to 365, default 7).
# ended_event_days = 7

# Optional. The portal's public address, put into the connection string so Hardpoint can open
# an event's page. Unset, it is the address the code was made on (through trusted_proxy's
# X-Forwarded-Proto and X-Forwarded-Host when set).
# portal_url = "https://cic.example.org"

# Optional. When the portal is reached through a proxy that terminates TLS: cookies stay
# Secure and __Host- prefixed, and X-Forwarded-* headers are believed from trusted_proxy only.
# trusted_proxy is one address, or a network ("192.0.2.0/24") when the proxy's address is not
# known in advance: every address in it can then claim any client address, so keep it narrow.
# [admin]
# behind_tls_proxy = true
# trusted_proxy = "192.0.2.10"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, ConfigError> {
        Config::parse(text, Path::new("/base"))
    }

    fn problems(text: &str) -> Vec<String> {
        match parse(text) {
            Err(ConfigError::Invalid(p)) => p,
            other => panic!("expected problems, got {other:?}"),
        }
    }

    const GOOD: &str = r#"
server_name = "CIC"
hostname = "relay.example.org"
fleet_listen = "0.0.0.0:7443"
admin_listen = "127.0.0.1:7444"
data_dir = "data"
backup_dir = "/var/backups/cic"
"#;

    #[test]
    fn the_example_parses() {
        let c = parse(EXAMPLE).unwrap();
        assert_eq!(c.hostname, "localhost");
        assert_eq!(c.data_dir, Path::new("/base/data"));
        assert!(c.tls.is_none());
    }

    #[test]
    fn a_good_config_resolves_paths() {
        let c = parse(GOOD).unwrap();
        assert_eq!(c.fleet_listen.port(), 7443);
        assert_eq!(c.backup_dir, Path::new("/var/backups/cic"));
        let with_tls = format!("{GOOD}\n[tls]\ncert = \"c.pem\"\nkey = \"k.pem\"\n");
        let c = parse(&with_tls).unwrap();
        assert_eq!(c.tls.unwrap().cert, Path::new("/base/c.pem"));
        assert_eq!(c.invite_port, 7443);
        assert_eq!(c.admin, AdminSettings::default());
    }

    #[test]
    fn the_admin_proxy_settings() {
        let proxied = format!(
            "invite_port = 443\n{GOOD}\n[admin]\nbehind_tls_proxy = true\ntrusted_proxy = \"192.0.2.10\"\n"
        );
        let c = parse(&proxied).unwrap();
        assert_eq!(c.invite_port, 443);
        assert!(c.admin.behind_tls_proxy);
        assert_eq!(c.admin.trusted_proxy, Some("192.0.2.10".parse().unwrap()));
        let p = problems(&format!("{GOOD}\n[admin]\nbehind_tls_proxy = true\n"));
        assert_eq!(p, ["admin.behind_tls_proxy needs admin.trusted_proxy"]);
        let p = problems(&format!("{GOOD}\n[admin]\ntrusted_proxy = \"proxy\"\n"));
        assert_eq!(
            p,
            ["admin.trusted_proxy must be an IP address or a network (address/prefix)"]
        );
    }

    #[test]
    fn bad_values_are_all_named() {
        let p = problems(
            r#"
server_name = ""
hostname = "not a host"
fleet_listen = "nope"
admin_listen = "127.0.0.1:1"
data_dir = "data"
backup_dir = "data/backups"
"#,
        );
        assert_eq!(p.len(), 4, "{p:?}");
        assert!(p.iter().any(|p| p.starts_with("server_name")));
        assert!(p.iter().any(|p| p.starts_with("hostname")));
        assert!(p.iter().any(|p| p.starts_with("fleet_listen")));
        assert!(p.iter().any(|p| p.contains("separate folders")));
    }

    #[test]
    fn the_two_ports_must_differ() {
        let text = GOOD.replace("127.0.0.1:7444", "127.0.0.1:7443");
        assert_eq!(
            problems(&text),
            ["fleet_listen and admin_listen must be different ports"]
        );
    }

    #[test]
    fn unknown_or_missing_keys_are_refused() {
        assert!(matches!(
            parse(&format!("{GOOD}\nextra = 1\n")),
            Err(ConfigError::Parse { .. })
        ));
        assert_eq!(problems("server_name = \"CIC\"\n").len(), 5);
    }

    fn with_env(text: &str, vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let vars: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let env = move |var: &str| {
            // The last setting of a variable wins, so a test can override one.
            vars.iter()
                .rev()
                .find(|(k, _)| k == var)
                .map(|(_, v)| v.clone())
        };
        Config::parse_with_env(text, Path::new("/base"), &env)
    }

    fn env_problems(text: &str, vars: &[(&str, &str)]) -> Vec<String> {
        match with_env(text, vars) {
            Err(ConfigError::Invalid(p)) => p,
            other => panic!("expected problems, got {other:?}"),
        }
    }

    /// What a container sets.
    const CONTAINER: &[(&str, &str)] = &[
        ("CIC_SERVER_NAME", "Fleet CIC"),
        ("CIC_INVITE_HOST", "Relay.Example.org"),
        ("CIC_INVITE_PORT", "24443"),
        ("CIC_FLEET_LISTEN", "0.0.0.0:7443"),
        ("CIC_ADMIN_LISTEN", "0.0.0.0:7444"),
        ("CIC_DATA_DIR", "/data"),
        ("CIC_BACKUP_DIR", "/backups"),
        ("CIC_BEHIND_TLS_PROXY", "true"),
        ("CIC_TRUSTED_PROXY", "198.51.100.0/24"),
    ];

    #[test]
    fn variables_alone_make_a_config() {
        let c = with_env("", CONTAINER).unwrap();
        assert_eq!(c.server_name, "Fleet CIC");
        assert_eq!(c.hostname, "relay.example.org");
        assert_eq!(c.fleet_listen.port(), 7443);
        assert_eq!(c.invite_port, 24443);
        assert_eq!(c.data_dir, Path::new("/data"));
        assert_eq!(c.backup_dir, Path::new("/backups"));
        assert!(c.admin.behind_tls_proxy);
        assert_eq!(
            c.admin.trusted_proxy,
            Some("198.51.100.0/24".parse().unwrap())
        );
        assert!(c.tls.is_none());
        assert_eq!(c.max_accounts, DEFAULT_MAX_ACCOUNTS as usize);
        assert_eq!(c.signups_per_hour, 50);
    }

    #[test]
    fn the_portal_url_is_set_by_variable_and_checked() {
        assert_eq!(with_env("", CONTAINER).unwrap().portal_url, None);
        let c = with_env(
            "",
            &[CONTAINER, &[("CIC_PORTAL_URL", "https://CIC.example.org/")]].concat(),
        )
        .unwrap();
        assert_eq!(c.portal_url.as_deref(), Some("https://CIC.example.org"));
        for good in [
            "http://127.0.0.1:7444",
            "https://example.org/cic",
            "https://[::1]:8443",
        ] {
            assert_eq!(portal_url(good).as_deref(), Some(good));
        }
        let long = format!("https://{}.org", "a".repeat(MAX_PORTAL_URL));
        for bad in [
            "cic.example.org",
            "ftp://cic.example.org",
            "https://",
            "https:///path",
            "https://cic.example.org/?a=b",
            "https://cic.example.org/#x",
            "https://cic example.org",
            "javascript:alert(1)",
            &long,
        ] {
            assert_eq!(portal_url(bad), None, "{bad}");
        }
        let p = env_problems(
            "",
            &[CONTAINER, &[("CIC_PORTAL_URL", "cic.example.org")]].concat(),
        );
        assert!(
            p.iter().any(|p| p.starts_with("portal_url must be")),
            "{p:?}"
        );
    }

    #[test]
    fn the_days_ended_events_are_kept_are_set_by_variable_and_checked() {
        assert_eq!(with_env("", CONTAINER).unwrap().ended_event_days, 7);
        let c = with_env(
            "",
            &[CONTAINER, &[("CIC_ENDED_EVENT_DAYS", "30")]].concat(),
        )
        .unwrap();
        assert_eq!(c.ended_event_days, 30);
        for bad in ["0", "366"] {
            let p = env_problems("", &[CONTAINER, &[("CIC_ENDED_EVENT_DAYS", bad)]].concat());
            assert!(
                p.iter()
                    .any(|p| p.contains("ended_event_days must be 1 to 365")),
                "{bad}: {p:?}"
            );
        }
    }

    #[test]
    fn the_sign_up_rate_is_set_by_variable_and_checked() {
        let c = with_env(
            "",
            &[CONTAINER, &[("CIC_SIGNUPS_PER_HOUR", "200")]].concat(),
        )
        .unwrap();
        assert_eq!(c.signups_per_hour, 200);
        let c = with_env(
            "",
            &[CONTAINER, &[("CIC_SIGNUPS_PER_HOUR", "1000")]].concat(),
        )
        .unwrap();
        assert_eq!(c.signups_per_hour, 1000);
        for bad in ["0", "1001"] {
            let p = env_problems("", &[CONTAINER, &[("CIC_SIGNUPS_PER_HOUR", bad)]].concat());
            assert!(
                p.iter()
                    .any(|p| p.contains("signups_per_hour must be 1 to 1000")),
                "{bad}: {p:?}"
            );
        }
        let p = env_problems(
            "",
            &[CONTAINER, &[("CIC_SIGNUPS_PER_HOUR", "many")]].concat(),
        );
        assert!(
            p.iter()
                .any(|p| p.starts_with("CIC_SIGNUPS_PER_HOUR \"many\"")),
            "{p:?}"
        );
    }

    #[test]
    fn the_account_cap_is_set_by_variable_and_checked() {
        let c = with_env("", &[CONTAINER, &[("CIC_MAX_ACCOUNTS", "50")]].concat()).unwrap();
        assert_eq!(c.max_accounts, 50);
        let p = env_problems("", &[CONTAINER, &[("CIC_MAX_ACCOUNTS", "lots")]].concat());
        assert!(
            p.iter().any(|p| p.starts_with("CIC_MAX_ACCOUNTS \"lots\"")),
            "{p:?}"
        );
        let p = env_problems("", &[CONTAINER, &[("CIC_MAX_ACCOUNTS", "0")]].concat());
        assert!(
            p.iter()
                .any(|p| p.contains("max_accounts must be at least 1")),
            "{p:?}"
        );
    }

    #[test]
    fn variables_win_over_the_file() {
        let file = format!("{GOOD}invite_port = 443\n[admin]\ntrusted_proxy = \"192.0.2.10\"\n");
        let c = with_env(
            &file,
            &[
                ("CIC_SERVER_NAME", "Other"),
                ("CIC_INVITE_PORT", "25000"),
                ("CIC_TRUSTED_PROXY", "192.0.2.0/24"),
                ("CIC_TLS_CERT", "c.pem"),
                ("CIC_TLS_KEY", "/etc/k.pem"),
                // Empty counts as unset.
                ("CIC_INVITE_HOST", ""),
            ],
        )
        .unwrap();
        assert_eq!(c.server_name, "Other");
        assert_eq!(c.hostname, "relay.example.org");
        assert_eq!(c.invite_port, 25000);
        assert_eq!(c.admin.trusted_proxy, Some("192.0.2.0/24".parse().unwrap()));
        let tls = c.tls.unwrap();
        assert_eq!(tls.cert, Path::new("/base/c.pem"));
        assert_eq!(tls.key, Path::new("/etc/k.pem"));
        let c = with_env(&file, &[("CIC_BEHIND_TLS_PROXY", "1")]).unwrap();
        assert!(c.admin.behind_tls_proxy);
    }

    #[test]
    fn variables_are_checked_like_the_file() {
        let mut vars = CONTAINER.to_vec();
        vars.extend([
            ("CIC_INVITE_HOST", "not a host"),
            ("CIC_ADMIN_LISTEN", "0.0.0.0:7443"),
            ("CIC_TRUSTED_PROXY", "198.51.100.1/24"),
            ("CIC_INVITE_PORT", "70000"),
            ("CIC_BEHIND_TLS_PROXY", "maybe"),
            ("CIC_TLS_CERT", "/c.pem"),
        ]);
        let p = env_problems("", &vars);
        assert_eq!(p.len(), 6, "{p:?}");
        assert!(p.iter().any(|p| p.starts_with("CIC_INVITE_PORT \"70000\"")));
        assert!(
            p.iter()
                .any(|p| p.starts_with("CIC_BEHIND_TLS_PROXY \"maybe\""))
        );
        assert!(p.iter().any(|p| p.starts_with("tls needs both")));
        assert!(p.iter().any(|p| p.starts_with("hostname")));
        assert!(p.iter().any(|p| p.contains("different ports")));
        assert!(p.iter().any(|p| p.starts_with("admin.trusted_proxy")));
        let mut vars = CONTAINER.to_vec();
        vars.push(("CIC_INVITE_PORT", "0"));
        let p = env_problems("", &vars);
        assert_eq!(p, ["invite_port must not be 0"]);
    }

    #[test]
    fn missing_keys_name_their_variables() {
        let p = env_problems("", &[("CIC_SERVER_NAME", "CIC")]);
        assert_eq!(p.len(), 5, "{p:?}");
        assert!(p.contains(
            &"hostname is not set: set CIC_INVITE_HOST or put it in the config file".to_owned()
        ));
        assert!(!p.iter().any(|p| p.starts_with("server_name")));
    }

    #[test]
    fn proxy_networks() {
        let net = |s: &str| s.parse::<ProxyNet>().unwrap();
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let one = net("192.0.2.10");
        assert!(one.contains(ip("192.0.2.10")));
        assert!(!one.contains(ip("192.0.2.11")));
        let range = net("203.0.113.0/25");
        assert!(range.contains(ip("203.0.113.0")));
        assert!(range.contains(ip("203.0.113.127")));
        assert!(range.contains(ip("::ffff:203.0.113.7")));
        assert!(!range.contains(ip("203.0.113.128")));
        assert!(!range.contains(ip("::1")));
        let v6 = net("2001:db8::/32");
        assert!(v6.contains(ip("2001:db8:1::1")));
        assert!(!v6.contains(ip("2001:db9::1")));
        assert!(!v6.contains(ip("203.0.113.1")));
        assert!(net("::1/128").contains(ip("::1")));
        for bad in [
            "",
            "proxy",
            "203.0.113.0/",
            "203.0.113.0/33",
            "203.0.113.0/+8",
            "203.0.113.1/24",
            "0.0.0.0/0",
            "::/0",
            "2001:db8::/129",
        ] {
            assert!(bad.parse::<ProxyNet>().is_err(), "{bad}");
        }
    }

    #[test]
    fn host_names() {
        for good in ["localhost", "a.b-c.example", "127.0.0.1", "::1"] {
            assert!(is_hostname(good), "{good}");
        }
        for bad in ["", "-a.b", "a..b", "a b", "a_b.c", "a.b-"] {
            assert!(!is_hostname(bad), "{bad}");
        }
    }
}
