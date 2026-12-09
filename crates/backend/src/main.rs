use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use clap::Parser;
use lighthouse_task_board_backend::{
    platform::{auth::ApiToken, config::AppConfig},
    serve, serve_with_token,
};

// The standalone server is long-running, so use jemalloc on Linux/macOS to
// keep the heap from fragmenting and to return free pages to the OS sooner.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[derive(Parser)]
#[command(
    name = "lighthouse-task-board-server",
    about = "Standalone Lighthouse Task Board backend"
)]
struct Args {
    /// SQLite database URL or path.
    #[arg(
        long,
        env = "DATABASE_URL",
        default_value = "sqlite://lighthouse-task-board.db?mode=rwc"
    )]
    db: String,

    /// Local TCP port to bind.
    #[arg(long, env = "PORT", default_value_t = 17820)]
    port: u16,

    /// Bearer token for protected API routes; generated and logged when omitted.
    #[arg(long, env = "API_TOKEN", hide_env_values = true)]
    token: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let api_token = match args.token.as_deref().map(str::trim) {
        Some(token) if !token.is_empty() => Some(ApiToken::from_secret(token)),
        _ => None,
    };
    let config = AppConfig::new(
        args.db,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), args.port),
    );

    if let Err(error) = lighthouse_task_board_backend::platform::logging::init_logging(
        &config.data_dir(),
        "lighthouse_task_board_backend=info,server=info",
    ) {
        eprintln!("failed to initialize file logging: {error}");
    }

    match api_token {
        Some(api_token) => serve_with_token(config, api_token).await,
        None => serve(config).await,
    }
}
