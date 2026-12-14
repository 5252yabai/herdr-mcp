use crate::{
    codex::Queue,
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
        let (binding, command) = self.prepare(alias, &destination).await?;
        let receipt = pending.commit(alias, &binding, command.client_id())?;
        Ok(receipt.finish(command.submit(self, message).await))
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

    async fn prepare(&self, alias: &str, destination: &str) -> Result<(String, Submission)> {
        if self.threads.is_some() {
            return Ok((
                crate::result::fingerprint("codex", destination),
                Submission::Queue(Queue::prepare(destination)?),
            ));
        }
        let target = self.target(alias).await?;
        ensure!(self.ready(alias, &target).await?, "Not writable");
        let binding = target.binding(self, alias);
        let info = target.info;
        if self.agents.contains_key(alias) {
            ensure!(destination == info.terminal_id, "Terminal changed");
            return Ok((binding, Submission::Pane(info.pane_id)));
        }
        let thread = info.thread(self).context("Unknown session")?;
        ensure!(destination == thread, "Conversation changed");
        if info.kind() == "codex" {
            return Ok((binding, Submission::Queue(Queue::prepare(thread)?)));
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
        Ok((binding, Submission::Prompt(info.pane_id)))
    }
}

enum Submission {
    Pane(String),
    Prompt(String),
    Queue(Queue),
}

impl Submission {
    fn client_id(&self) -> Option<&str> {
        match self {
            Self::Queue(queue) => queue.client_id(),
            Self::Pane(_) | Self::Prompt(_) => None,
        }
    }

    async fn submit(self, cfg: &Config, message: &str) -> Result<&'static str> {
        match self {
            Self::Prompt(pane) => cfg.herdr().prompt(&pane, message).await?,
            Self::Pane(pane) => cfg.herdr().run(&pane, message).await?,
            Self::Queue(queue) => return queue.submit(message).await,
        }
        Ok("submitted")
    }
}
