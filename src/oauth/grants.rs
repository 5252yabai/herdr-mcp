use crate::config::{now, random};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

fn digest(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))
}

pub(super) fn open(file: &Path) -> Result<Connection> {
    let db = Connection::open(file)?;
    db.busy_timeout(std::time::Duration::from_millis(500))?;
    db.execute("CREATE TABLE IF NOT EXISTS grants(kind TEXT, digest TEXT PRIMARY KEY, expires REAL, data TEXT)",[])?;
    Ok(db)
}
pub(super) fn update<T>(file: &Path, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let mut db = open(file)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM grants WHERE expires<=?", [now()])?;
    let result = f(&tx)?;
    tx.commit()?;
    Ok(result)
}
pub(super) fn save(db: &Connection, kind: &str, expires: f64, data: &Value) -> Result<String> {
    let key = random()?;
    db.execute(
        "INSERT INTO grants VALUES(?,?,?,?)",
        params![kind, digest(&key), expires, data.to_string()],
    )?;
    Ok(key)
}
pub(super) fn lookup(db: &Connection, kind: &str, key: &str) -> Result<Value> {
    let data: String = db.query_row(
        "SELECT data FROM grants WHERE kind=? AND digest=? AND expires>?",
        params![kind, digest(key), now()],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&data)?)
}
pub(super) fn limit(db: &Connection, kind: &str, n: u32) -> Result<()> {
    let count: u32 = db.query_row("SELECT COUNT(*) FROM grants WHERE kind=?", [kind], |r| {
        r.get(0)
    })?;
    ensure!(count < n, "Too many requests");
    Ok(())
}
pub(super) fn consume(db: &Connection, kind: &str, key: &str) -> Result<Value> {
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
pub(crate) fn pair(root: &Path, send: bool) -> Result<String> {
    update(&root.join("oauth.sqlite"), |db| {
        db.execute("DELETE FROM grants WHERE kind='pair'", [])?;
        save(db, "pair", now() + 300., &json!({"send":send}))
    })
}
pub(crate) fn revoke(root: &Path) -> Result<()> {
    open(&root.join("oauth.sqlite"))?.execute("DELETE FROM grants", [])?;
    Ok(())
}

const DAY: i64 = 86_400;
const REFRESH_LIFETIME: i64 = 90 * DAY;
const ACCESS_LIFETIME: i64 = 15 * 60;

pub(super) fn issue(
    db: &Connection,
    client: &str,
    resource: &str,
    scopes: &[String],
) -> Result<Value> {
    let time = now() as i64;
    let expiry = time + REFRESH_LIFETIME;
    let end = time + ACCESS_LIFETIME;
    db.execute(
        "UPDATE grants SET expires=? WHERE kind='client' AND digest=? AND expires>?",
        params![expiry + DAY, digest(client), time],
    )?;
    let mut data = json!({"resource":resource,"scopes":scopes});
    let access = save(db, "access", end as f64, &data)?;
    data["client_id"] = json!(client);
    data["expires_at"] = json!(expiry);
    let refresh = save(db, "refresh", expiry as f64, &data)?;
    Ok(
        json!({"access_token":access,"refresh_token":refresh,"scope":scopes.join(" "),"token_type":"Bearer","expires_in":end-time}),
    )
}

pub(super) fn scopes(s: &str) -> Result<Vec<String>> {
    let values: Vec<String> = s.split_ascii_whitespace().map(str::to_owned).collect();
    ensure!(
        values.iter().any(|k| k == "read") && values.iter().all(|k| k == "read" || k == "send"),
        "Invalid scope"
    );
    Ok(values)
}
pub(super) fn check_scope(s: &str, allowed: &[String]) -> Result<Vec<String>> {
    let requested = scopes(s)?;
    ensure!(
        requested.iter().all(|k| allowed.contains(k)),
        "Scope escalation"
    );
    Ok(requested)
}
pub(super) fn scope_list(data: &Value) -> Result<Vec<String>> {
    let list: Vec<String> =
        serde_json::from_value(data.get("scopes").context("Missing scopes")?.clone())?;
    ensure!(list.iter().any(|k| k == "read"), "Missing read scope");
    Ok(list)
}
