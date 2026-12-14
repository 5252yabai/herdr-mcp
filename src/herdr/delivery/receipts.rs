use crate::config::{now, valid_request_id};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt::Write, path::Path, time::Duration};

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

pub(super) enum Reservation<'a> {
    Existing(Value),
    New(Pending<'a>),
}

pub(super) struct Pending<'a> {
    receipt: Receipt<'a>,
    remote: bool,
}

pub(super) struct Receipt<'a> {
    db: Connection,
    id: &'a str,
}

pub(super) fn reserve<'a>(
    path: &Path,
    remote: bool,
    id: &'a str,
    destination: &str,
    message: &str,
) -> Result<Reservation<'a>> {
    let digest = legacy_digest(destination, message)?;
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_millis(500))?;
    db.execute(
        "CREATE TABLE IF NOT EXISTS requests(
        id TEXT PRIMARY KEY, receipt TEXT, digest TEXT, created REAL, delivery TEXT)",
        [],
    )?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let now = now();
    let previous = db
        .query_row(
            "SELECT receipt,digest,delivery,created FROM requests
         WHERE id=?1 OR (digest=?2 AND created>?3)
         ORDER BY id=?1 DESC LIMIT 1",
            params![id, digest, now - 300.],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, f64>(3)?,
                ))
            },
        )
        .optional()?;
    if let Some((key, hash, state, created)) = previous {
        ensure!(hash == digest, "Request ID already used");
        if db.table_exists(None, "links")? {
            let channel: Option<bool> = db
                .query_row("SELECT remote FROM links WHERE receipt=?", [&key], |row| {
                    row.get(0)
                })
                .optional()?;
            ensure!(
                channel.is_none_or(|value| value == remote),
                "Request belongs to another channel"
            );
        }
        db.execute(
            "INSERT OR IGNORE INTO requests VALUES (?,?,?,?,?)",
            params![id, key, hash, created, state],
        )?;
        db.execute_batch("COMMIT")?;
        return Ok(Reservation::Existing(
            json!({"receipt":key,"delivery":state}),
        ));
    }
    db.execute(
        "INSERT INTO requests VALUES (?,?,?,?,'uncertain')",
        params![id, id, digest, now],
    )?;
    Ok(Reservation::New(Pending {
        receipt: Receipt { db, id },
        remote,
    }))
}

impl<'a> Pending<'a> {
    pub(super) fn commit(
        self,
        alias: &str,
        binding: &str,
        client_id: Option<&str>,
    ) -> Result<Receipt<'a>> {
        let db = &self.receipt.db;
        db.execute(
            "CREATE TABLE IF NOT EXISTS links(
            receipt TEXT PRIMARY KEY, alias TEXT NOT NULL, binding TEXT NOT NULL,
            client_id TEXT, outcome TEXT, remote INTEGER NOT NULL)",
            [],
        )?;
        db.execute(
            "INSERT INTO links(receipt,alias,binding,client_id,remote) VALUES(?,?,?,?,?)",
            params![self.receipt.id, alias, binding, client_id, self.remote],
        )?;
        db.execute_batch("COMMIT")?;
        Ok(self.receipt)
    }
}

impl Receipt<'_> {
    pub(super) fn finish(self, delivered: Option<&str>) -> Value {
        let state = delivered
            .filter(|state| {
                self.db
                    .execute(
                        "UPDATE requests SET delivery=? WHERE receipt=?",
                        params![state, self.id],
                    )
                    .is_ok()
            })
            .unwrap_or("uncertain");
        json!({"receipt":self.id,"delivery":state})
    }
}

pub(super) struct Record {
    pub(super) receipt: String,
    pub(super) delivery: String,
    pub(super) alias: String,
    pub(super) hash: String,
    pub(super) client_id: Option<String>,
    pub(super) outcome: Option<String>,
}

pub(super) fn lookup(path: &Path, remote: bool, id: Option<&Value>) -> Result<Record> {
    let key = match id {
        None => None,
        Some(Value::String(id)) if valid_request_id(id) => Some(id),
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

pub(super) fn cache(path: &Path, receipt: &str, id: &str, state: &str) -> rusqlite::Result<usize> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute(
        "UPDATE links SET outcome=? WHERE receipt=? AND client_id=? AND outcome IS NULL",
        params![state, receipt, id],
    )
}
