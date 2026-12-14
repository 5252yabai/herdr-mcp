use crate::{
    config::{Config, safe_id},
    herdr::Target,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

pub fn fingerprint(kind: &str, id: &str) -> String {
    format!("{:x}", Sha256::digest(format!("{kind}:{id}")))
}
impl Target {
    pub fn binding(&self, cfg: &Config, alias: &str) -> String {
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

pub fn track(
    db: &Connection,
    receipt: &str,
    alias: &str,
    binding: &str,
    client_id: Option<&str>,
    remote: bool,
) -> Result<()> {
    db.execute("CREATE TABLE IF NOT EXISTS links(receipt TEXT PRIMARY KEY,alias TEXT NOT NULL,binding TEXT NOT NULL,client_id TEXT, outcome TEXT,remote INTEGER NOT NULL)",[])?;
    db.execute(
        "INSERT INTO links(receipt,alias,binding,client_id,remote) VALUES(?,?,?,?,?)",
        params![receipt, alias, binding, client_id, remote],
    )?;
    Ok(())
}

struct Record {
    receipt: String,
    delivery: String,
    alias: String,
    hash: String,
    client_id: Option<String>,
    outcome: Option<String>,
}

fn lookup(path: &Path, remote: bool, id: Option<&Value>) -> Result<Record> {
    let key = match id {
        None => None,
        Some(Value::String(id)) if safe_id(id) && (1..=64).contains(&id.len()) => Some(id),
        _ => anyhow::bail!("Invalid request ID"),
    };
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(db.query_row(
        "SELECT r.receipt,r.delivery,l.alias,l.binding,l.client_id,l.outcome
         FROM requests r JOIN links l ON r.receipt=l.receipt
         WHERE l.remote=?1 AND ((?2 IS NULL AND r.id=r.receipt) OR r.id=?2)
         ORDER BY r.created DESC,r.rowid DESC LIMIT 1",
        params![remote, key],
        |row| {
            Ok(Record {
                receipt: row.get(0)?,
                delivery: row.get(1)?,
                alias: row.get(2)?,
                hash: row.get(3)?,
                client_id: row.get(4)?,
                outcome: row.get(5)?,
            })
        },
    )?)
}

fn cache(path: &Path, receipt: &str, id: &str, state: &str) -> rusqlite::Result<usize> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute(
        "UPDATE links SET outcome=? WHERE receipt=? AND client_id=? AND outcome IS NULL",
        params![state, receipt, id],
    )
}

impl Config {
    pub fn sending(&self) -> bool {
        !self.session_send.is_empty() || !self.writable.is_empty() || self.threads.is_some()
    }

    pub async fn result(&self, path: &Path, remote: bool, id: Option<&Value>) -> Result<Value> {
        ensure!(self.sending(), "Delivery is disabled");
        let Record {
            receipt,
            delivery,
            alias,
            hash,
            client_id,
            outcome,
        } = lookup(path, remote, id)?;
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
            && let Some(state) = crate::codex::Client::execution(&t, &id).await
        {
            result["execution"] = json!(state);
            if matches!(state, "completed" | "failed" | "interrupted") {
                let _ = cache(path, &receipt, &id, state);
            }
        }
        Ok(result)
    }
}
