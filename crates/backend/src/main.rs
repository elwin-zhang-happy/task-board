use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use clap::Parser;
use task_board_backend::{platform::config::AppConfig, serve};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "task-board-server", about = "Standalone Task Board backend")]
struct Args {
    /// SQLite database URL or path.
    #[arg(
        long,
        env = "DATABASE_URL",
        default_value = "sqlite://task-board.db?mode=rwc"
    )]
    db: String,

    /// Local TCP port to bind.
    #[arg(long, env = "PORT", default_value_t = 17820)]
    port: u16,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("task_board_backend=info,server=info")),
        )
        .init();

    let args = Args::parse();
    let config = AppConfig::new(
        args.db,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), args.port),
    );

    serve(config).await
}
