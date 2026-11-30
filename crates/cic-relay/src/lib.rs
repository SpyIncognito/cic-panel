//! CIC (Combat Information Center): the hosted fleet relay for Hardpoint. The fleet port (TLS,
//! the identity challenge both ways, event joins and role-filtered relaying), the portal on a
//! separate port (accounts and sign-up codes, events with their units and roles, each event's
//! Live page with its card stream and layouts, backups), and the JSON data store.

pub mod admin;
pub mod auth;
pub mod backup;
pub mod binding;
pub mod clock;
pub mod codes;
pub mod config;
pub mod events;
pub mod fleet;
pub mod html;
pub mod keys;
pub mod layouts;
pub mod limit;
pub mod metrics;
pub mod relay;
pub mod store;
pub mod templates;
pub mod tls;
pub mod token;
pub mod tz;
pub mod users;
pub mod wire;

use std::io;

use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::config::Config;
use crate::relay::Relay;
use crate::store::Store;

pub const SERVER_FILE: &str = "server.json";

/// What the relay records about itself, written on first start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerRecord {
    pub schema_version: u32,
    pub created: String,
    /// The identity key members pin; kept here so a backup says which server it is from.
    pub identity: String,
}

/// Opens the data folder, makes the identity key on first start, and records the server.
pub fn prepare(config: &Config) -> io::Result<(Store, fleet_proto::Identity)> {
    let store = Store::open(&config.data_dir)?;
    let (identity, made) = keys::load_or_create(&config.data_dir)?;
    if made {
        tracing::info!(
            "made the server identity key in {}",
            config.data_dir.display()
        );
    }
    let record = ServerRecord {
        schema_version: 1,
        created: backup::rfc3339(std::time::SystemTime::now()),
        identity: identity.public().to_string(),
    };
    match store.read::<ServerRecord>(SERVER_FILE)? {
        Some(r) if r.identity == record.identity => {}
        _ => store.write(SERVER_FILE, &record)?,
    }
    Ok((store, identity))
}

/// How often ended events are checked for clearing.
const CLEAR_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

/// Prints the first-admin setup code to standard output only: never to the log or the disk.
fn print_setup_code(code: &auth::SetupCode, admin: std::net::SocketAddr) {
    let line = "=".repeat(72);
    println!(
        "{line}\nCIC FIRST ADMIN SETUP\n\n  Setup code: {}\n\n  Valid for 10 minutes, once. Open http://{admin}/setup (or your portal\n  address) and enter it with the first admin's username and password.\n  Restart the relay for a new code if this one expires.\n{line}",
        code.code
    );
}

/// Runs the fleet and admin ports until Ctrl-C or SIGTERM.
pub async fn run(config: Config) -> io::Result<()> {
    let (store, identity) = prepare(&config)?;
    let tls = TlsAcceptor::from(tls::server_config(&config)?);
    let relay = Relay::new(config.clone(), identity, store)?;
    let key = relay.public_key();
    let fleet = TcpListener::bind(config.fleet_listen).await?;
    let admin = TcpListener::bind(config.admin_listen).await?;
    tracing::info!(
        "{} as {}: fleet port {}, admin port {}, identity {} ({})",
        config.server_name,
        config.hostname,
        fleet.local_addr()?,
        admin.local_addr()?,
        key,
        key.fingerprint()
    );
    if !config.admin_listen.ip().is_loopback() && !config.admin.behind_tls_proxy {
        tracing::warn!(
            "the admin portal listens on {} over plain HTTP; keep it on a private network",
            config.admin_listen
        );
    }
    let code = relay.auth().issue_setup_code(relay.now_ms())?;
    if let Some(code) = code {
        tracing::info!("no admin yet: the setup code is on standard output");
        print_setup_code(&code, admin.local_addr()?);
    }
    let fleet_task = tokio::spawn(relay.clone().serve(fleet, tls));
    let admin_task = tokio::spawn(admin::serve(admin, relay.clone()));
    let clear_task = tokio::spawn(async move {
        let mut every = tokio::time::interval(CLEAR_EVERY);
        loop {
            every.tick().await;
            relay.clear_ended();
        }
    });
    let result = tokio::select! {
        r = fleet_task => r.map_err(io::Error::other).and_then(|r| r),
        r = admin_task => r.map_err(io::Error::other).and_then(|r| r),
        () = shutdown() => {
            tracing::info!("stopping");
            Ok(())
        }
    };
    clear_task.abort();
    result
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        let mut term =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(s) => s,
                Err(_) => return ctrl_c.await,
            };
        tokio::select! {
            () = ctrl_c => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    ctrl_c.await;
}
