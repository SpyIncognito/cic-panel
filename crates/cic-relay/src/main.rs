//! `cic-relay`: run the relay, or one of its commands. See the README.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

use cic_relay::backup::write_backup;
use cic_relay::config::{Config, EXAMPLE};

const USAGE: &str = "\
Usage: cic-relay [--config <file>] [command]

Commands:
  run           Run the fleet and admin ports (the default)
  backup        Write a timestamped copy of the JSON data to the backup folder
  identity      Print the server identity key and fingerprint, for invites
  check-config  Check the config file and say what is wrong
  init-config   Print a starting config file

The config file is --config, else $CIC_RELAY_CONFIG, else cic-relay.toml in this folder if
there is one. CIC_* environment variables set keys over the file (see the README).";

enum Command {
    Run,
    Backup,
    Identity,
    CheckConfig,
    InitConfig,
}

/// The config file, if there is one, and the command.
fn parse_args() -> Result<(Option<PathBuf>, Command), String> {
    let mut config = std::env::var_os("CIC_RELAY_CONFIG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut command = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                config = Some(args.next().ok_or("--config needs a file")?.into());
            }
            "--help" | "-h" | "help" => return Err(String::new()),
            _ if command.is_some() => return Err(format!("unexpected argument {arg:?}")),
            "run" => command = Some(Command::Run),
            "backup" => command = Some(Command::Backup),
            "identity" => command = Some(Command::Identity),
            "check-config" => command = Some(Command::CheckConfig),
            "init-config" => command = Some(Command::InitConfig),
            _ => return Err(format!("unknown command {arg:?}")),
        }
    }
    // Only a file asked for by name must exist; without one, variables alone will do.
    let config = config.or_else(|| {
        let default = PathBuf::from("cic-relay.toml");
        default.exists().then_some(default)
    });
    Ok((config, command.unwrap_or(Command::Run)))
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let (path, command) = match parse_args() {
        Ok(parsed) => parsed,
        Err(problem) => {
            if !problem.is_empty() {
                eprintln!("{problem}\n");
            }
            eprintln!("{USAGE}");
            return if problem.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
    };
    if let Command::InitConfig = command {
        print!("{EXAMPLE}");
        return ExitCode::SUCCESS;
    }
    let source = path.as_ref().map_or_else(
        || "the environment (no config file)".to_owned(),
        |p| p.display().to_string(),
    );
    let config = match Config::load(path.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            // File errors name the file already.
            if path.is_none() {
                eprint!("{source}: ");
            }
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let result = match command {
        Command::CheckConfig => {
            println!("{source}: ok");
            Ok(())
        }
        Command::Identity => cic_relay::prepare(&config).map(|(_, identity)| {
            let key = identity.public();
            println!("host        {}", config.hostname);
            println!("fleet port  {}", config.invite_port);
            println!("identity    {key}");
            println!("fingerprint {}", key.fingerprint());
        }),
        Command::Backup => cic_relay::prepare(&config).and_then(|(store, _)| {
            let path = write_backup(
                &store,
                &config.server_name,
                &config.backup_dir,
                SystemTime::now(),
            )?;
            println!("{}", path.display());
            Ok(())
        }),
        Command::Run => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .and_then(|rt| rt.block_on(cic_relay::run(config))),
        Command::InitConfig => unreachable!("handled before the config is read"),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cic-relay: {e}");
            ExitCode::FAILURE
        }
    }
}
