use crate::{
    config::{Config, now, printable, safe_id},
    herdr::Target,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt::Write, path::Path};
use tokio::sync::Mutex;

static DELIVERY: Mutex<()> = Mutex::const_new(());

fn legacy_digest(destination: &str, message: &str) -> Result<String> {
    let serialized = format!(
        "[{}, {}]",
        serde_json::to_string(destination)?,
        serde_json::to_string(message.trim())?
    );
    let mut ascii = String::new();
    for c in serialized.encode_utf16() {
        if c < 127 {
            ascii.push(c as u8 as char)
        } else {
            write!(ascii, "\\u{c:04x}")?
        }
    }
    Ok(format!("{:x}", Sha256::digest(ascii)))
}

fn reserve(tx: &Connection, id: &str, digest: &str) -> Result<Option<Value>> {
    let now = now();
    let previous=tx.query_row("SELECT receipt,digest,delivery,created FROM requests WHERE id=?1 OR (digest=?2 AND created>?3) ORDER BY id=?1 DESC LIMIT 1",params![id,digest,now-300.],|row|Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,f64>(3)?))).optional()?;
    let receipt = if let Some((key, hash, state, created)) = previous {
        ensure!(hash == digest, "Request ID already used");
        tx.execute(
            "INSERT OR IGNORE INTO requests VALUES (?,?,?,?,?)",
            params![id, key, hash, created, state],
        )?;
        Some(json!({"receipt":key,"delivery":state}))
    } else {
        tx.execute(
            "INSERT INTO requests VALUES (?,?,?,?,'uncertain')",
            params![id, id, digest, now],
        )?;
        None
    };

    Ok(receipt)
}

impl Config {
    async fn confirmed_idle(&self, pane: &str) -> Result<bool> {
        let state = self.query(&["agent", "explain", pane, "--json"]).await?;
        Ok(state["state"] == "idle"
            && state["visible_idle"] == true
            && state["visible_blocker"] == false
            && state["visible_working"] == false)
    }
    pub async fn ready(&self, alias: &str, target: &Target) -> Result<bool> {
        if self.agents.contains_key(alias) {
            return self.dedicated_ready(alias, target).await;
        }
        let agent = &target.info;
        if agent.thread(self).is_none() {
            return Ok(false);
        }
        match (agent.kind(), agent.state()) {
            ("codex", "working" | "idle" | "done") => Ok(true),
            ("claude", "idle" | "done") => self.confirmed_idle(&agent.pane_id).await,
            _ => Ok(false),
        }
    }
    async fn dedicated_ready(&self, alias: &str, target: &Target) -> Result<bool> {
        let agent = &target.info;
        if !self.writable.iter().any(|k| k == alias)
            || !target.dedicated
            || (self.public_host.is_some() && agent.kind() == "claude")
        {
            return Ok(false);
        }
        match agent.state() {
            "idle" => Ok(true),
            "done" => self.confirmed_idle(&agent.pane_id).await,
            _ => Ok(false),
        }
    }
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
        ensure!(
            (1..=64).contains(&id.len()) && safe_id(id),
            "Invalid request ID"
        );
        let _lock = DELIVERY.lock().await;
        let destination = if let Some(threads) = &self.threads {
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
        };
        let hash = legacy_digest(&destination, message)?;
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_millis(500))?;
        db.execute("CREATE TABLE IF NOT EXISTS requests(id TEXT PRIMARY KEY, receipt TEXT, digest TEXT, created REAL, delivery TEXT)",[])?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        if let Some(previous) = reserve(&db, id, &hash)? {
            if db.table_exists(None, "links")? {
                let channel: Option<bool> = db
                    .query_row(
                        "SELECT remote FROM links WHERE receipt=?",
                        [previous["receipt"].as_str()],
                        |row| row.get(0),
                    )
                    .optional()?;
                ensure!(
                    channel.is_none_or(|value| value == remote),
                    "Request belongs to another channel"
                );
            }
            db.execute_batch("COMMIT")?;
            return Ok(previous);
        }
        let (latest, binding, command) = self.prepare(alias).await?;
        ensure!(destination == latest, "Conversation changed");
        let client_id = if matches!(command, Submission::Queue(..)) {
            crate::codex::message_id()?
        } else {
            None
        };
        crate::result::track(&db, id, alias, &binding, client_id.as_deref(), remote)?;
        db.execute_batch("COMMIT")?;
        let delivered = command.submit(self, message, client_id.as_deref()).await;
        let state = match delivered {
            Ok(state)
                if db
                    .execute(
                        "UPDATE requests SET delivery=? WHERE receipt=?",
                        params![state, id],
                    )
                    .is_ok() =>
            {
                state
            }
            _ => "uncertain",
        };
        Ok(json!({"receipt":id,"delivery":state}))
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
        let data = self.query(&["agent", "get", &info.pane_id]).await?;
        let latest: crate::herdr::Agent = serde_json::from_value(data["agent"].clone())?;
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
                cfg.query(&["agent", "prompt", &pane, message]).await?;
                Ok("submitted")
            }
            Self::Pane(pane) => {
                cfg.herdr(&["pane", "run", &pane, message]).await?;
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
