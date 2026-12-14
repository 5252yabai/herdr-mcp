mod codex;
mod delivery;
mod grants;
mod herdr;
mod launch;
mod mcp;
mod overview;
mod receipts;
mod result;
use anyhow::{Result, ensure};
use axum::{
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
};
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
    Url {
        #[arg(long, hide = true)]
        local: bool,
    },
    Install,
    Serve {
        #[arg(long)]
        port: Option<u16>,
    },
}

#[derive(Subcommand)]
enum Remote {
    Install {
        #[arg(num_args = 3)]
        settings: Vec<String>,
    },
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
            Remote::Install { settings } => {
                let cfg = Config::load(&root)?;
                cfg.validate()?;
                let file = root.join("remote.json");
                if let [host, client_id, callback] = settings.as_slice() {
                    let new = oauth::Settings {
                        host: host.clone(),
                        client_id: client_id.clone(),
                        callback: callback.clone(),
                    };
                    new.validate()?;
                    if load::<oauth::Settings>(&file).ok().as_ref() != Some(&new) {
                        grants::revoke(&root)?;
                        let tmp = root.join("remote.new");
                        fs::write(&tmp, serde_json::to_vec_pretty(&new)?)?;
                        fs::rename(tmp, &file)?;
                    }
                }
                load::<oauth::Settings>(&file)?.validate()?;
                return launch::install(&root, &cfg, Some("remote"));
            }
            Remote::Pair { send } => {
                println!("{}", grants::pair(&root, send)?);
                return Ok(());
            }
            Remote::Revoke => return grants::revoke(&root),
            Remote::Serve { port } => {
                return serve(
                    oauth::router(&root, Config::load(&root)?)?,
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
        (Config::load(&root)?, "secret", "deliveries.sqlite", 8040)
    };
    cfg.validate()?;
    let key = root.join(secret);
    if queue && matches!(service, Service::Install) && !key.exists() {
        rotate(&key)?
    }
    let token = fs::read_to_string(key)?;
    let token = token.trim();
    ensure!(safe_id(token) && token.len() >= 43, "Invalid secret");
    let port = match service {
        Service::Install => return launch::install(&root, &cfg, queue.then_some("queue")),
        Service::Url { .. } => {
            println!("http://127.0.0.1:{default_port}/{token}/mcp");
            return Ok(());
        }
        Service::Serve { port } => port,
    };
    let app = mcp::router(
        Arc::new(cfg),
        root.join(db),
        &format!("/{token}/mcp"),
        vec!["127.0.0.1".into(), "localhost".into()],
        false,
    )
    .layer(middleware::from_fn(local_only));
    serve(app, port.unwrap_or(default_port)).await
}

async fn local_only(request: Request, next: Next) -> Result<Response, StatusCode> {
    if request.headers().keys().any(|header| {
        let name = header.as_str();
        matches!(name, "forwarded" | "x-real-ip") || name.starts_with("x-forwarded-")
    }) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(next.run(request).await)
}

async fn serve(app: axum::Router, port: u16) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("{}", listener.local_addr()?.port());
    axum::serve(listener, app).await?;
    Ok(())
}
