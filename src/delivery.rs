use crate::{
    config::{Config, printable, valid_request_id},
    receipts::{self, Reservation},
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::path::Path;
use tokio::sync::Mutex;

static DELIVERY: Mutex<()> = Mutex::const_new(());

impl Config {
    pub async fn send(
        &self,
        path: &Path,
        remote: bool,
        alias: &str,
        message: &str,
        id: &str,
    ) -> Result<Value> {
        ensure!(
            !message.trim().is_empty()
                && printable(message)
                && !message.trim_start().starts_with(['/', '!', '-'])
                && message.chars().count() <= 1000,
            "Invalid message"
        );
        ensure!(valid_request_id(id), "Invalid request ID");
        let _lock = DELIVERY.lock().await;
        let destination = self.destination(alias).await?;
        let pending = match receipts::reserve(path, remote, id, &destination, message)? {
            Reservation::Existing(previous) => return Ok(previous),
            Reservation::New(pending) => pending,
        };
        let (latest, binding, command) = self.prepare(alias).await?;
        ensure!(destination == latest, "Conversation changed");
        let client_id = if matches!(command, Submission::Queue(..)) {
            crate::codex::message_id()?
        } else {
            None
        };
        let receipt = pending.commit(alias, &binding, client_id.as_deref())?;
        let delivered = command.submit(self, message, client_id.as_deref()).await;
        Ok(receipt.finish(delivered))
    }

    async fn destination(&self, alias: &str) -> Result<String> {
        Ok(if let Some(threads) = &self.threads {
            threads.get(alias).context("Unknown conversation")?.clone()
        } else if let Some(terminal) = self.agents.get(alias) {
            ensure!(self.writable.iter().any(|k| k == alias), "Not writable");
            terminal.clone()
        } else {
            let agent = self
                .available()
                .await?
                .remove(alias)
                .context("Missing agent")?;
            agent
                .thread(self)
                .context("Unverified conversation")?
                .to_string()
        })
    }

    async fn prepare(&self, alias: &str) -> Result<(String, String, Submission)> {
        if let Some(threads) = &self.threads {
            let thread = threads.get(alias).context("Unknown conversation")?;
            return Submission::queue(thread);
        }
        let target = self.target(alias).await?;
        ensure!(self.ready(alias, &target).await?, "Not writable");
        let binding = target.binding(self, alias);
        let info = target.info;
        if self.agents.contains_key(alias) {
            return Ok((info.terminal_id, binding, Submission::Pane(info.pane_id)));
        }
        let thread = info.thread(self).context("Unknown session")?;
        if info.kind() == "codex" {
            return Submission::queue(thread);
        }
        let latest = self.herdr().agent(&info.pane_id).await?;
        ensure!(
            latest.terminal_id == info.terminal_id
                && latest.pane_id == info.pane_id
                && latest.kind() == "claude"
                && latest.thread(self) == Some(thread)
                && matches!(latest.state(), "idle" | "done")
                && self
                    .checked(latest)
                    .await?
                    .is_some_and(|v| v.pid == target.pid),
            "Claude session changed"
        );
        Ok((
            thread.to_string(),
            binding,
            Submission::Prompt(info.pane_id),
        ))
    }
}
enum Submission {
    Pane(String),
    Prompt(String),
    Queue(std::path::PathBuf, String),
}
impl Submission {
    fn queue(thread: &str) -> Result<(String, String, Submission)> {
        Ok((
            thread.to_owned(),
            crate::result::fingerprint("codex", thread),
            Self::Queue(which::which("codex")?, thread.to_owned()),
        ))
    }
    async fn submit(
        self,
        cfg: &Config,
        message: &str,
        client_id: Option<&str>,
    ) -> Result<&'static str> {
        match self {
            Self::Prompt(pane) => {
                cfg.herdr().prompt(&pane, message).await?;
                Ok("submitted")
            }
            Self::Pane(pane) => {
                cfg.herdr().run(&pane, message).await?;
                Ok("submitted")
            }
            Self::Queue(exe, thread) => {
                if let Some(id) = client_id
                    && let Some(client) = crate::codex::Client::connect().await
                    && client.queue(&thread, id, message).await?
                {
                    return Ok("queued");
                }
                use std::{process::Stdio, time::Duration};
                let mut cmd = tokio::process::Command::new(exe);
                cmd.args(["queue", "--thread", &thread, "--message", message])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                ensure!(
                    tokio::time::timeout(Duration::from_secs(10), cmd.status())
                        .await??
                        .success(),
                    "Queue failed"
                );
                Ok("queued")
            }
        }
    }
}
