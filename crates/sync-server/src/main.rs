//! `sync-server` CLI: init, serve, and local device-key administration.

use std::{net::SocketAddr, path::PathBuf};

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand};
use lighthouse_task_board_sync_server::{
    admin::{self, KeyOutcome},
    config::{Config, DEFAULT_BIND, DEFAULT_DATA_DIR, DEFAULT_WORKSPACE_NAME, TlsConfig},
    db, maintenance, serve,
};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "sync-server",
    version,
    about = "Lighthouse Task Board sync hub",
    long_about = "Relays Lighthouse Task Board changes between devices. \
                  One server serves one workspace; keys are per device."
)]
struct Cli {
    /// Data directory holding the SQLite database and backups.
    #[arg(
        long,
        global = true,
        env = "SYNC_DATA_DIR",
        default_value = DEFAULT_DATA_DIR,
        value_name = "DIR"
    )]
    data_dir: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create the data directory, database, and workspace.
    Init {
        /// Workspace name; ignored when the workspace already exists.
        #[arg(long, default_value = DEFAULT_WORKSPACE_NAME)]
        name: String,
    },
    /// Serve the sync API until Ctrl-C.
    Serve(ServeArgs),
    /// Write a `VACUUM INTO` backup into `<data-dir>/backups` (keeps 10).
    Backup,
    /// Run retention pruning and a due VACUUM once, without serving.
    Maintain,
    /// Create, list, rotate, or revoke device keys.
    Key {
        #[command(subcommand)]
        command: KeyCommand,
    },
}

#[derive(Debug, Args)]
struct ServeArgs {
    /// Address to listen on. Non-loopback addresses require TLS.
    #[arg(long, env = "SYNC_BIND", default_value = DEFAULT_BIND, value_name = "ADDR")]
    bind: SocketAddr,

    /// PEM certificate chain for built-in TLS.
    #[arg(long, value_name = "FILE", requires = "tls_key")]
    tls_cert: Option<PathBuf>,

    /// PEM private key for built-in TLS.
    #[arg(long, value_name = "FILE", requires = "tls_cert")]
    tls_key: Option<PathBuf>,

    /// Allow plaintext HTTP on a non-loopback address (trusted networks only).
    #[arg(long)]
    allow_insecure_http: bool,

    /// Use X-Forwarded-For for per-IP rate limiting (behind a reverse proxy).
    #[arg(long)]
    trust_proxy: bool,
}

impl ServeArgs {
    fn into_config(self, data_dir: PathBuf) -> anyhow::Result<Config> {
        let tls = match (self.tls_cert, self.tls_key) {
            (Some(cert), Some(key)) => Some(TlsConfig { cert, key }),
            (None, None) => None,
            _ => bail!("--tls-cert and --tls-key must be supplied together"),
        };

        let config = Config {
            data_dir,
            bind: self.bind,
            tls,
            allow_insecure_http: self.allow_insecure_http,
            trust_proxy: self.trust_proxy,
        };
        config.validate()?;
        Ok(config)
    }
}

#[derive(Debug, Subcommand)]
enum KeyCommand {
    /// Create a device key. The full key is printed exactly once.
    Create {
        /// Device display name (1-80 characters).
        #[arg(long)]
        name: String,
    },
    /// List devices with key prefix, last-seen time, ack cursor, and status.
    List,
    /// Issue a new key for a device, keeping its id and number blocks.
    Rotate {
        /// Device id (UUID) or exact display name.
        target: String,
    },
    /// Revoke a device; its key stops working immediately.
    Revoke {
        /// Device id (UUID) or exact display name.
        target: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let cli = Cli::parse();
    run(cli).await
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Init { name } => {
            let outcome = admin::init(&cli.data_dir, &name)
                .await
                .context("failed to initialize the sync server")?;
            if outcome.created {
                println!(
                    "Initialized workspace {:?} ({})",
                    outcome.workspace.name, outcome.workspace.id
                );
            } else {
                println!(
                    "Workspace already initialized: {:?} ({})",
                    outcome.workspace.name, outcome.workspace.id
                );
            }
            println!("Database: {}", outcome.database_path.display());
        }
        Command::Serve(args) => {
            let config = args.into_config(cli.data_dir)?;
            serve(config).await.context("sync server failed")?;
        }
        Command::Backup => {
            let path = db::backup_now(&cli.data_dir)
                .await
                .context("failed to back up the sync database")?;
            println!("Backup written: {}", path.display());
        }
        Command::Maintain => {
            let pool = db::initialize_data_dir(&cli.data_dir)
                .await
                .context("failed to open the sync database")?;
            let (outcome, vacuumed) = maintenance::run_once(&pool)
                .await
                .context("maintenance failed")?;
            pool.close().await;
            println!(
                "Pruned {} changes through {}; {} tombstones; vacuumed: {vacuumed}",
                outcome.changes_pruned, outcome.pruned_through, outcome.tombstones_pruned
            );
        }
        Command::Key { command } => match command {
            KeyCommand::Create { name } => {
                let outcome = admin::create_key(&cli.data_dir, &name)
                    .await
                    .context("failed to create the device key")?;
                print_new_key("Created device", &outcome);
            }
            KeyCommand::List => {
                let devices = admin::list_keys(&cli.data_dir)
                    .await
                    .context("failed to list devices")?;
                if devices.is_empty() {
                    println!("No devices registered.");
                } else {
                    println!("{}", admin::format_device_list(&devices));
                }
            }
            KeyCommand::Rotate { target } => {
                let outcome = admin::rotate_key(&cli.data_dir, &target)
                    .await
                    .context("failed to rotate the device key")?;
                print_new_key("Rotated key for device", &outcome);
            }
            KeyCommand::Revoke { target } => {
                let device = admin::revoke_key(&cli.data_dir, &target)
                    .await
                    .context("failed to revoke the device")?;
                println!(
                    "Revoked device {:?} ({}); its key now returns 401.",
                    device.name, device.id
                );
            }
        },
    }

    Ok(())
}

fn print_new_key(heading: &str, outcome: &KeyOutcome) {
    println!(
        "{heading} {:?} ({})",
        outcome.device.name, outcome.device.id
    );
    println!("  prefix: {}", outcome.device.key_prefix);
    println!("  key:    {}", outcome.key);
    println!("The full key is shown only once; store it now. Lost keys must be rotated.");
}

fn init_tracing() {
    let filter = std::env::var("SYNC_LOG").unwrap_or_else(|_| "info".to_owned());
    let filter = EnvFilter::try_new(filter).unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("sync-server").chain(arguments.iter().copied()))
            .expect("arguments should parse")
    }

    #[test]
    fn parses_init_with_global_data_dir_after_the_subcommand() {
        let cli = parse(&["init", "--data-dir", "board-data", "--name", "Board"]);
        assert_eq!(cli.data_dir, PathBuf::from("board-data"));
        match cli.command {
            Command::Init { name } => assert_eq!(name, "Board"),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_all_key_subcommands() {
        let cli = parse(&["--data-dir", "d", "key", "create", "--name", "Laptop"]);
        assert!(matches!(
            cli.command,
            Command::Key {
                command: KeyCommand::Create { .. }
            }
        ));

        let cli = parse(&["key", "rotate", "Laptop"]);
        assert!(matches!(
            cli.command,
            Command::Key {
                command: KeyCommand::Rotate { .. }
            }
        ));

        let cli = parse(&["key", "revoke", "Laptop"]);
        assert!(matches!(
            cli.command,
            Command::Key {
                command: KeyCommand::Revoke { .. }
            }
        ));

        let cli = parse(&["key", "list"]);
        assert!(matches!(
            cli.command,
            Command::Key {
                command: KeyCommand::List
            }
        ));
    }

    #[test]
    fn parses_maintenance_commands() {
        assert!(matches!(parse(&["backup"]).command, Command::Backup));
        assert!(matches!(parse(&["maintain"]).command, Command::Maintain));
    }

    #[test]
    fn serve_defaults_to_the_loopback_address() {
        let cli = parse(&["serve"]);
        let Command::Serve(args) = cli.command else {
            panic!("expected serve");
        };
        let config = args.into_config(cli.data_dir).unwrap();
        assert_eq!(config.bind.to_string(), DEFAULT_BIND);
        assert!(config.tls.is_none());
        assert!(!config.allow_insecure_http);
    }

    #[test]
    fn serve_rejects_plaintext_on_non_loopback_unless_allowed() {
        let cli = parse(&["serve", "--bind", "0.0.0.0:17830"]);
        let Command::Serve(args) = cli.command else {
            panic!("expected serve");
        };
        let error = args.into_config(cli.data_dir).unwrap_err().to_string();
        assert!(error.contains("without TLS"), "unexpected error: {error}");

        let cli = parse(&["serve", "--bind", "0.0.0.0:17830", "--allow-insecure-http"]);
        let Command::Serve(args) = cli.command else {
            panic!("expected serve");
        };
        args.into_config(cli.data_dir).unwrap();
    }

    #[test]
    fn tls_flags_must_be_supplied_together() {
        assert!(Cli::try_parse_from(["sync-server", "serve", "--tls-cert", "cert.pem"]).is_err());
    }
}
