use super::{Agent, Foreground};
use crate::config::{Config, printable};
use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

impl Config {
    async fn output(&self, args: &[&str]) -> Result<String> {
        let mut cmd = Command::new("herdr");
        cmd.args(["--session", &self.session])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let out = timeout(Duration::from_secs(4), cmd.output()).await??;
        ensure!(out.status.success(), "Herdr unavailable");
        Ok(String::from_utf8(out.stdout)?)
    }

    async fn query(&self, args: &[&str]) -> Result<Value> {
        let mut response: Value = serde_json::from_str(&self.output(args).await?)?;
        response
            .get_mut("result")
            .map(Value::take)
            .context("Missing Herdr result")
    }

    async fn field<T: DeserializeOwned>(&self, args: &[&str], key: &str) -> Result<T> {
        let mut result = self.query(args).await?;
        let field = result.get_mut(key).context("Missing Herdr field")?;
        Ok(serde_json::from_value(field.take())?)
    }

    pub(super) async fn list_agents(&self) -> Result<Vec<Agent>> {
        self.field(&["agent", "list"], "agents").await
    }

    pub(super) async fn agent(&self, pane: &str) -> Result<Agent> {
        self.field(&["agent", "get", pane], "agent").await
    }

    pub(super) async fn foreground(&self, pane: &str) -> Result<Foreground> {
        self.field(&["pane", "process-info", "--pane", pane], "process_info")
            .await
    }

    pub(super) async fn recognizes(&self, name: &str, kind: &str) -> Result<bool> {
        let report: Value = serde_json::from_str(
            &self
                .output(&[
                    "agent",
                    "explain",
                    "--file",
                    "/dev/null",
                    "--agent",
                    name,
                    "--json",
                ])
                .await?,
        )?;
        Ok(report["agent"] == kind
            && report["manifest_source"]
                .as_str()
                .is_some_and(|s| !s.is_empty()))
    }

    pub(super) async fn confirmed_idle(&self, pane: &str) -> Result<bool> {
        let state: Value =
            serde_json::from_str(&self.output(&["agent", "explain", pane, "--json"]).await?)?;
        Ok(state["state"] == "idle"
            && state["visible_idle"] == true
            && state["visible_blocker"] == false
            && state["visible_working"] == false)
    }

    pub(super) async fn tab_title(&self, id: &str) -> Result<Option<String>> {
        let data = self.query(&["tab", "get", id]).await?;
        let tab = &data["tab"];
        let label = tab["label"].as_str().unwrap_or_default().trim();
        Ok(
            (tab["tab_id"] == id && printable(label) && !label.is_empty() && !label.contains('/'))
                .then(|| label.chars().take(80).collect()),
        )
    }

    pub(super) async fn visible_tail(&self, pane: &str, limit: usize) -> Result<String> {
        let screen = self
            .output(&["pane", "read", pane, "--source", "visible"])
            .await?;
        let text = screen.trim();
        let start = text
            .char_indices()
            .rev()
            .nth(limit - 1)
            .map_or(0, |(i, _)| i);
        Ok(text[start..].to_owned())
    }

    pub(super) async fn prompt(&self, pane: &str, message: &str) -> Result<()> {
        self.query(&["agent", "prompt", pane, message]).await?;
        Ok(())
    }

    pub(super) async fn run_in_pane(&self, pane: &str, message: &str) -> Result<()> {
        self.output(&["pane", "run", pane, message]).await?;
        Ok(())
    }
}
