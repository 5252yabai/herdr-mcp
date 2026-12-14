mod delivery;
mod grants;
mod herdr;
mod mcp;
use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
mod config;
mod oauth;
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
    Remote {
        #[command(subcommand)]
        action: Remote,
    },
    Queue {
        #[command(subcommand)]
        action: Service,
    },
    #[command(flatten)]
    Local(Service),
}

#[derive(Subcommand)]
enum Service {
    Serve {
        #[arg(long)]
        port: Option<u16>,
    },
}

#[derive(Subcommand)]
enum Remote {
    Pair {
        #[arg(long)]
        send: bool,
    },
    Revoke,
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
    let (queue, service) = match cli.action {
        Action::Init { machine, prefix } => return init(&root, machine, prefix),
        Action::Remote { action } => match action {
            Remote::Pair { send } => {
                println!("{}", grants::pair(&root, send)?);
                return Ok(());
            }
            Remote::Revoke => return grants::revoke(&root),
            Remote::Serve { port } => {
                return serve(
                    oauth::router(&root, load(&root.join("config.json"))?)?,
                    port.unwrap_or(8042),
                )
                .await;
            }
        },
        Action::Rotate => return rotate(&root.join("secret")),
        Action::Queue { action } => (true, action),
        Action::Local(action) => (false, action),
    };
    let (cfg, secret, db, default_port) = if queue {
        let threads: std::collections::BTreeMap<String, String> =
            load(&root.join("local-threads.json"))?;
        ensure!(
            threads.values().all(|id| valid_thread(id)),
            "Invalid thread"
        );
        (
            Config {
                machine: "local-codex".into(),
                tool_prefix: Some(String::new()),
                threads: Some(threads),
                ..Default::default()
            },
            "local-queue.secret",
            "local-queue.sqlite",
            8041,
        )
    } else {
        (
            load(&root.join("config.json"))?,
            "secret",
            "deliveries.sqlite",
            8040,
        )
    };
    let Service::Serve { port } = service;
    let token = fs::read_to_string(root.join(secret))?;
    let token = token.trim();
    ensure!(safe_id(token) && token.len() >= 43, "Invalid secret");
    cfg.validate()?;
    let mut hosts = vec!["127.0.0.1".to_string(), "localhost".to_string()];
    hosts.extend(cfg.public_host.clone());
    let app = mcp::router(
        Arc::new(cfg),
        root.join(db),
        &format!("/{token}/mcp"),
        hosts,
        false,
    );
    serve(app, port.unwrap_or(default_port)).await
}
async fn serve(app: axum::Router, port: u16) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("{}", listener.local_addr()?.port());
    axum::serve(listener, app).await?;
    Ok(())
}
