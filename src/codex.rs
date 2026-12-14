use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    env,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::PathBuf,
    time::Duration,
};
use tokio::{net::UnixStream, time::timeout};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};

pub struct Client(WebSocketStream<UnixStream>, u64);

fn socket() -> Option<PathBuf> {
    let home = env::var_os("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|dir| dir.join(".codex")))?;
    let path = home.join("app-server-control/app-server-control.sock");
    let meta = path.metadata().ok()?;
    (path.is_absolute() && meta.file_type().is_socket() && meta.uid() == unsafe { libc::geteuid() })
        .then_some(path)
}

pub fn message_id() -> Result<Option<String>> {
    if socket().is_none() {
        return Ok(None);
    }
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Randomness unavailable"))?;
    Ok(Some(
        uuid::Builder::from_random_bytes(bytes)
            .into_uuid()
            .to_string(),
    ))
}

impl Client {
    async fn send(&mut self, data: Value) -> Result<()> {
        self.0.send(Message::Text(data.to_string().into())).await?;
        Ok(())
    }
    async fn call(&mut self, method: &str, params: Value) -> Result<Option<Value>> {
        self.1 += 1;
        self.send(json!({"method":method,"id":self.1,"params":params}))
            .await?;
        while let Some(frame) = self.0.next().await {
            if let Message::Text(data) = frame? {
                let mut msg: Value = serde_json::from_str(&data)?;
                if msg["id"] == self.1 && msg.get("method").is_none() {
                    if msg["error"]["code"] == -32601 && msg.get("result").is_none() {
                        return Ok(None);
                    }
                    ensure!(msg.get("result").is_some(), "Codex request rejected");
                    return Ok(Some(msg["result"].take()));
                }
            }
        }
        bail!("Codex disconnected")
    }
    async fn initialize() -> Result<Self> {
        let stream = UnixStream::connect(socket().context("No daemon")?).await?;
        let mut c = Self(client_async("ws://localhost/", stream).await?.0, 0);
        let params = json!({
            "clientInfo":{"name":"herdr_mcp","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        });
        c.call("initialize", params)
            .await?
            .context("Unsupported initialization")?;
        c.send(json!({"method":"initialized","params":{}})).await?;
        Ok(c)
    }
    pub async fn connect() -> Option<Self> {
        timeout(Duration::from_secs(2), Self::initialize())
            .await
            .ok()?
            .ok()
    }
    pub async fn queue(mut self, thread: &str, id: &str, message: &str) -> Result<bool> {
        let params = json!({"threadId":thread,"clientUserMessageId":id,"input":[{"type":"text","text":message,"text_elements":[]}]});
        let Some(reply) = timeout(
            Duration::from_secs(8),
            self.call("thread/queue/add", params),
        )
        .await??
        else {
            return Ok(false);
        };
        ensure!(
            reply["queuedSubmission"]["clientUserMessageId"] == id,
            "Missing confirmation"
        );
        Ok(true)
    }
    async fn find(&mut self, thread: &str, id: &str) -> Result<&'static str> {
        if let Ok(Some(queue)) = self
            .call("thread/queue/list", json!({"threadId":thread,"limit":100}))
            .await
            && queue["data"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["clientUserMessageId"] == id))
        {
            return Ok("queued");
        }
        let mut params =
            json!({"threadId":thread,"limit":10,"itemsView":"full","sortDirection":"desc"});
        for _ in 0..4 {
            let page = self
                .call("thread/turns/list", params.clone())
                .await?
                .context("Turns unavailable")?;
            for turn in page["data"].as_array().context("No turns")? {
                if turn["items"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|i| i["type"] == "userMessage" && i["clientId"] == id)
                }) {
                    return Ok(match turn["status"].as_str() {
                        Some("inProgress") => "working",
                        Some("completed") => "completed",
                        Some("failed") => "failed",
                        Some("interrupted") => "interrupted",
                        _ => "unknown",
                    });
                }
            }
            let Some(cursor) = page["nextCursor"].as_str() else {
                break;
            };
            params["cursor"] = json!(cursor);
        }
        Ok("unknown")
    }
    pub async fn execution(thread: &str, id: &str) -> Option<&'static str> {
        let mut client = Self::connect().await?;
        timeout(Duration::from_secs(4), client.find(thread, id))
            .await
            .ok()?
            .ok()
    }
}
