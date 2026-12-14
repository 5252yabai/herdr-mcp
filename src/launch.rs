use crate::config::Config;
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path, process::Command, time::Duration};

fn dependencies(cfg: &Config) -> Result<String> {
    let mut paths = Vec::new();
    if cfg.threads.is_none() {
        paths.push(which::which("herdr")?);
        if cfg.session_send.iter().any(|k| k == "claude") {
            let help = Command::new("herdr")
                .args(["agent", "prompt", "--help"])
                .output()?;
            ensure!(
                help.status.success()
                    && [help.stdout, help.stderr]
                        .iter()
                        .any(|out| String::from_utf8_lossy(out).contains("herdr agent prompt")),
                "Herdr needs agent prompt"
            );
        }
    }
    if cfg.threads.is_some() || cfg.session_send.iter().any(|k| k == "codex") {
        paths.push(which::which("codex")?);
        ensure!(
            Command::new("codex")
                .args(["queue", "--help"])
                .output()?
                .status
                .success(),
            "Codex needs queue support"
        );
    }
    let mut dirs: Vec<_> = paths.iter().filter_map(|exe| exe.parent()).collect();
    dirs.dedup();
    dirs.extend([Path::new("/usr/bin"), Path::new("/bin")]);
    std::env::join_paths(dirs)?
        .into_string()
        .map_err(|_| anyhow::anyhow!("Invalid PATH"))
}

fn launchctl(args: &[&str]) -> Result<()> {
    ensure!(
        Command::new("/bin/launchctl")
            .args(args)
            .status()?
            .success(),
        "launchctl failed"
    );
    Ok(())
}

pub(crate) fn install(root: &Path, cfg: &Config, mode: Option<&str>) -> Result<()> {
    let label = match mode {
        Some("queue") => "local.herdr-mcp.codex-queue",
        Some("remote") => "local.herdr-mcp.oauth",
        _ => "local.herdr-mcp",
    };
    let dir = std::env::home_dir()
        .context("Missing home")?
        .join("Library/LaunchAgents");
    fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{label}.plist"));
    let mut args = vec![
        std::env::current_exe()?,
        "--config-dir".into(),
        root.canonicalize()?,
    ];
    if let Some(mode) = mode {
        args.push(mode.into())
    }
    args.push("serve".into());
    let job = serde_json::json!({
        "Label":label,"ProgramArguments":args,
        "EnvironmentVariables":{"PATH":dependencies(cfg)?},
        "RunAtLoad":true,"KeepAlive":true,"ThrottleInterval":15,
        "StandardErrorPath":root.join("server.log")
    });
    let mut data = vec![];
    plist::to_writer_xml(&mut data, &job)?;
    let uid = String::from_utf8(Command::new("/usr/bin/id").arg("-u").output()?.stdout)?;
    let domain = format!("gui/{}", uid.trim());
    let service = format!("{domain}/{label}");
    let loaded = || {
        Command::new("/bin/launchctl")
            .args(["print", &service])
            .output()
            .is_ok_and(|out| out.status.success())
    };
    let previous = fs::read(&file).ok();
    if loaded() {
        if previous.as_ref() == Some(&data) {
            return launchctl(&["kickstart", "-k", &service]);
        }
        launchctl(&["bootout", &service])?;
        for _ in 0..50 {
            if !loaded() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        ensure!(!loaded(), "Previous launch agent still active");
    }
    let bootstrap = |bytes: &[u8]| -> Result<()> {
        let temp = file.with_extension("new");
        fs::write(&temp, bytes)?;
        fs::rename(temp, &file)?;
        launchctl(&["bootstrap", &domain, file.to_str().context("Invalid path")?])
    };
    if let Err(error) = bootstrap(&data) {
        if let Some(previous) = previous {
            bootstrap(&previous)?
        }
        return Err(error);
    }
    Ok(())
}
