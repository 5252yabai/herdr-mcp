mod codex;
mod receipts;

use super::Target;
use crate::config::{Config, printable, valid_request_id};
use anyhow::{Context, Result, ensure};
use codex::Queue;
use receipts::{Record, Reservation};
use serde_json::Value;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::sync::Mutex;

static DELIVERY: Mutex<()> = Mutex::const_new(());

fn fingerprint(kind: &str, id: &str) -> String {
    format!("{:x}", Sha256::digest(format!("{kind}:{id}")))
}
impl Target {
    fn binding(&self, cfg: &Config, alias: &str) -> String {
        if let Some(thread) = self
            .info
            .thread(cfg)
            .filter(|_| !cfg.agents.contains_key(alias))
        {
            return fingerprint(self.info.kind(), thread);
        }
        fingerprint(
            self.info.kind(),
            &format!(
                "{}:{}:{}",
                self.info.terminal_id, self.pid, self.info.agent_session
            ),
        )
    }
}

impl Config {
    pub(crate) async fn send(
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
        let client_id = match &command {
            Submission::Queue(queue) => queue.client_id.as_deref(),
            _ => None,
        };
        let receipt = pending.commit(alias, &binding, client_id)?;
        let delivery = match command {
            Submission::Prompt(pane) => self.prompt(&pane, message).await.map(|()| "submitted"),
            Submission::Pane(pane) => self.run_in_pane(&pane, message).await.map(|()| "submitted"),
            Submission::Queue(queue) => queue.submit(message).await,
        };
        Ok(receipt.finish(delivery.ok()))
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
                fingerprint("codex", destination),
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
        let latest = self.agent(&info.pane_id).await?;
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

    pub(crate) async fn result(
        &self,
        path: &Path,
        remote: bool,
        id: Option<&Value>,
    ) -> Result<Value> {
        let Record {
            receipt,
            delivery,
            alias,
            hash,
            client_id,
            outcome,
        } = receipts::lookup(path, remote, id)?;
        let mut result =
            json!({"receipt":receipt,"delivery":delivery,"execution":"unknown","agent":alias});
        let thread = if let Some(threads) = &self.threads {
            Some(
                threads
                    .get(&alias)
                    .filter(|t| fingerprint("codex", t) == hash)
                    .context("Conversation changed")?
                    .clone(),
            )
        } else {
            let target = self.target(&alias).await?;
            ensure!(
                !self.agents.contains_key(&alias) || self.writable.contains(&alias),
                "Sharing disabled"
            );
            ensure!(target.binding(self, &alias) == hash, "Conversation changed");
            result["agent_state"] = json!(target.info.state());
            target.info.thread(self).map(str::to_owned)
        };
        if let Some(state) = outcome {
            result["execution"] = json!(state);
        } else if let (Some(t), Some(id)) = (thread, client_id)
            && let Some(state) = codex::execution(&t, &id).await
        {
            result["execution"] = json!(state);
            if matches!(state, "completed" | "failed" | "interrupted") {
                let _ = receipts::cache(path, &receipt, &id, state);
            }
        }
        Ok(result)
    }
}

enum Submission {
    Pane(String),
    Prompt(String),
    Queue(Queue),
}
