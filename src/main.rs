mod delivery;
mod herdr;
mod mcp;
use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
mod config;
use config::*;
use std::{fs, path::PathBuf, sync::Arc};

#[derive(Parser)]
struct Cli {
    #[arg(long)]
    config_dir: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    Init {
        machine: Option<String>,
        #[arg(long, default_value = "")]
        prefix: String,
    },
    Rotate,
    Serve {
        #[arg(long)]
        port: Option<u16>,
    },
}

#[tokio::main(worker_threads = 4)]
async fn main() -> Result<()> {
    unsafe {
        libc::umask(0o077);
    }
    let cli = Cli::parse();
    let root = cli
        .config_dir
        .unwrap_or_else(|| std::env::home_dir().unwrap().join(".config/herdr-mcp"));
    let port = match cli.action {
        Action::Init { machine, prefix } => return init(&root, machine, prefix),
        Action::Rotate => return rotate(&root.join("secret")),
        Action::Serve { port } => port,
    };
    let cfg: Config = load(&root.join("config.json"))?;
    let token = fs::read_to_string(root.join("secret"))?;
    let token = token.trim();
    ensure!(safe_id(token) && token.len() >= 43, "Invalid secret");
    cfg.validate()?;
    let mut hosts = vec!["127.0.0.1".to_string(), "localhost".to_string()];
    hosts.extend(cfg.public_host.clone());
    let app = mcp::router(
        Arc::new(cfg),
        root.join("deliveries.sqlite"),
        &format!("/{token}/mcp"),
        hosts,
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port.unwrap_or(8040))).await?;
    println!("{}", listener.local_addr()?.port());
    axum::serve(listener, app).await?;
    Ok(())
}
