use crate::config::{now, random};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

fn digest(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))
}

pub fn open(file: &Path) -> Result<Connection> {
    let db = Connection::open(file)?;
    db.busy_timeout(std::time::Duration::from_millis(500))?;
    db.execute("CREATE TABLE IF NOT EXISTS grants(kind TEXT, digest TEXT PRIMARY KEY, expires REAL, data TEXT)",[])?;
    Ok(db)
}
pub fn update<T>(file: &Path, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let mut db = open(file)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM grants WHERE expires<=?", [now()])?;
    let result = f(&tx)?;
    tx.commit()?;
    Ok(result)
}
pub fn save(db: &Connection, kind: &str, expires: f64, data: Value) -> Result<String> {
    let key = random()?;
    db.execute(
        "INSERT INTO grants VALUES(?,?,?,?)",
        params![kind, digest(&key), expires, data.to_string()],
    )?;
    Ok(key)
}
pub fn lookup(db: &Connection, kind: &str, key: &str) -> Result<Value> {
    let data: String = db.query_row(
        "SELECT data FROM grants WHERE kind=? AND digest=? AND expires>?",
        params![kind, digest(key), now()],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&data)?)
}
pub fn limit(db: &Connection, kind: &str, n: u32) -> Result<()> {
    let count: u32 = db.query_row("SELECT COUNT(*) FROM grants WHERE kind=?", [kind], |r| {
        r.get(0)
    })?;
    ensure!(count < n, "Too many requests");
    Ok(())
}
pub fn consume(db: &Connection, kind: &str, key: &str) -> Result<Value> {
    let data = lookup(db, kind, key)?;
    ensure!(
        db.execute(
            "DELETE FROM grants WHERE kind=? AND digest=?",
            params![kind, digest(key)]
        )? == 1,
        "Grant already consumed"
    );
    Ok(data)
}
pub fn pair(root: &Path, send: bool) -> Result<String> {
    update(&root.join("oauth.sqlite"), |db| {
        db.execute("DELETE FROM grants WHERE kind='pair'", [])?;
        save(db, "pair", now() + 300., json!({"send":send}))
    })
}
pub fn revoke(root: &Path) -> Result<()> {
    open(&root.join("oauth.sqlite"))?.execute("DELETE FROM grants", [])?;
    Ok(())
}

pub fn issue(
    db: &Connection,
    client: &str,
    resource: &str,
    scopes: Vec<String>,
    deadline: Option<i64>,
) -> Result<Value> {
    let time = now() as i64;
    let expiry = deadline.unwrap_or(time + 30 * 86400);
    let end = expiry.min(time + 900);
    ensure!(end > time, "Expired grant");
    if deadline.is_none() {
        db.execute(
            "UPDATE grants SET expires=? WHERE kind='client' AND digest=?",
            params![time + 31 * 86400, digest(client)],
        )?;
    }
    let data = |expires| json!({"client_id":client,"resource":resource,"scopes":scopes,"expires_at":expires});
    let access = save(db, "access", end as f64, data(end))?;
    let refresh = save(db, "refresh", expiry as f64, data(expiry))?;
    Ok(
        json!({"access_token":access,"refresh_token":refresh,"scope":scopes.join(" "),"token_type":"Bearer","expires_in":end-time}),
    )
}

pub fn scopes(s: &str) -> Result<Vec<String>> {
    let values: Vec<String> = s.split_ascii_whitespace().map(str::to_owned).collect();
    ensure!(
        values.iter().any(|k| k == "read") && values.iter().all(|k| k == "read" || k == "send"),
        "Invalid scope"
    );
    Ok(values)
}
pub fn check_scope(s: &str, allowed: &[String]) -> Result<Vec<String>> {
    let requested = scopes(s)?;
    ensure!(
        requested.iter().all(|k| allowed.contains(k)),
        "Scope escalation"
    );
    Ok(requested)
}
pub fn scope_list(data: &Value) -> Result<Vec<String>> {
    let list: Vec<String> =
        serde_json::from_value(data.get("scopes").context("Missing scopes")?.clone())?;
    ensure!(list.iter().any(|k| k == "read"), "Missing read scope");
    Ok(list)
}
