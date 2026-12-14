use crate::{
    config::{Config, safe_id},
    herdr::Target,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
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
) -> Result<()> {
    db.execute("CREATE TABLE IF NOT EXISTS links(receipt TEXT PRIMARY KEY,alias TEXT NOT NULL,binding TEXT NOT NULL,client_id TEXT, outcome TEXT)",[])?;
    db.execute(
        "INSERT INTO links(receipt,alias,binding,client_id) VALUES(?,?,?,?)",
        params![receipt, alias, binding, client_id],
    )?;
    Ok(())
}

struct Link {
    alias: String,
    hash: String,
    client_id: Option<String>,
    outcome: Option<String>,
}
struct Record {
    result: Value,
    link: Option<Link>,
}
fn lookup(path: &Path, id: Option<&Value>) -> Result<Record> {
    let key = match id {
        None => None,
        Some(Value::String(id)) if safe_id(id) && (1..=64).contains(&id.len()) => Some(id),
        _ => anyhow::bail!("Invalid request ID"),
    };
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (receipt,state):(String,String)=db.query_row(
        "SELECT receipt,delivery FROM requests WHERE (?1 IS NULL AND id=receipt) OR id=?1 ORDER BY created DESC,rowid DESC LIMIT 1",
        [key],|row|Ok((row.get(0)?,row.get(1)?)))?;
    let link = if db.table_exists(None, "links")? {
        db.query_row(
            "SELECT alias,binding,client_id,outcome FROM links WHERE receipt=?",
            [&receipt],
            |r| {
                Ok(Link {
                    alias: r.get(0)?,
                    hash: r.get(1)?,
                    client_id: r.get(2)?,
                    outcome: r.get(3)?,
                })
            },
        )
        .optional()?
    } else {
        None
    };
    Ok(Record {
        result: json!({"receipt":receipt,"delivery":state,"execution":"unknown"}),
        link,
    })
}

impl Config {
    pub fn sending(&self) -> bool {
        !self.session_send.is_empty() || !self.writable.is_empty() || self.threads.is_some()
    }

    pub async fn result(&self, path: &Path, id: Option<&Value>) -> Result<Value> {
        ensure!(self.sending(), "Delivery is disabled");
        let Record { mut result, link } = lookup(path, id)?;
        let Some(Link {
            alias,
            hash,
            client_id,
            outcome,
        }) = link
        else {
            return Ok(result);
        };
        let thread = if let Some(threads) = &self.threads {
            let Some(t) = threads
                .get(&alias)
                .filter(|t| fingerprint("codex", t) == hash)
            else {
                return Ok(result);
            };
            Some(t.clone())
        } else {
            let Ok(target) = self.target(&alias).await else {
                return Ok(result);
            };
            if target.binding(self, &alias) != hash {
                return Ok(result);
            }
            result["agent_state"] = json!(target.info.state());
            target.info.thread(self).map(str::to_owned)
        };
        result["agent"] = json!(alias);
        if let Some(state) = outcome {
            result["execution"] = json!(state);
        } else if let (Some(t), Some(id)) = (thread, client_id)
            && let Some(state) = crate::codex::Client::execution(&t, &id).await
        {
            result["execution"] = json!(state);
            if matches!(state, "completed" | "failed" | "interrupted") {
                let _=Connection::open_with_flags(path,rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE).and_then(|db|db.execute("UPDATE links SET outcome=? WHERE receipt=? AND client_id=? AND outcome IS NULL", params![state,result["receipt"].as_str(),id]));
            }
        }
        Ok(result)
    }
}
