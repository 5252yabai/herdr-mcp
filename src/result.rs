use crate::{
    config::Config,
    herdr::Target,
    receipts::{self, Record},
};
use anyhow::{Context, Result, ensure};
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
            && let Some(state) = crate::codex::Client::execution(&t, &id).await
        {
            result["execution"] = json!(state);
            if matches!(state, "completed" | "failed" | "interrupted") {
                let _ = receipts::cache(path, &receipt, &id, state);
            }
        }
        Ok(result)
    }
}
