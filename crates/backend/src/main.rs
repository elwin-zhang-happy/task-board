use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use clap::Parser;
use task_board_backend::{
    platform::{auth::ApiToken, config::AppConfig},
    serve, serve_with_token,
};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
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

    /// Bearer token for protected API routes; generated and logged when omitted.
    #[arg(long, env = "API_TOKEN", hide_env_values = true)]
    token: Option<String>,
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
    let api_token = match args.token.as_deref().map(str::trim) {
        Some(token) if !token.is_empty() => Some(ApiToken::from_secret(token)),
        _ => None,
    };
    let config = AppConfig::new(
        args.db,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), args.port),
    );

    match api_token {
        Some(api_token) => serve_with_token(config, api_token).await,
        None => serve(config).await,
    }
}
