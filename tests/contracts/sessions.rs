use super::*;

#[test]
fn shells_and_wrong_scripts_never_receive_access() {
    let d = Fixture::new();
    d.fake("zsh");
    for mode in ["off", "status", "read"] {
        let mut cfg = manual();
        cfg["discovery"] = json!(mode);
        let api = d.launch(Mode::Local, &cfg);
        assert_eq!(api.ok("status", json!({}))["agents"], json!({}));
        api.denied("read", json!({"agent":"wiki"}));
        api.denied("send", task("wiki", "wrong", "one"));
    }
    d.fake("gemini");
    let api = d.launch(Mode::Local, &manual());
    for (script, visible) in [("/opt/bin/gemini.js", true), ("other.js", false)] {
        d.process(json!({"foreground_processes":[{"pid":3,"name":"node","argv":["node",script,"gemini"]}]}));
        assert_eq!(
            api.ok("status", json!({}))["agents"]["wiki"] == "idle",
            visible
        );
    }
}

#[test]
fn malformed_agent_lists_never_grant_access_to_a_registered_terminal() {
    let d = Fixture::new();
    d.fake("codex");
    let api = d.launch(Mode::Local, &manual());
    let agents = json!([agent("codex", THREAD)]);
    for invalid in [json!({"result":[agents]}), json!([{"agents":agents}])] {
        d.write("list", invalid.to_string());
        api.denied("read", json!({"agent":"wiki"}));
    }
}

#[test]
fn status_discovery_and_read_discovery_never_grant_write() {
    let d = Fixture::new();
    d.fake("codex");
    for mode in ["status", "read"] {
        let cfg =
            config(json!({"discovery":mode,"writable":["manual"],"agents":{"manual":"absent"}}));
        let api = d.launch(Mode::Local, &cfg);
        let states = api.ok("status", json!({}));
        let alias = states["agents"].as_object().unwrap().keys().next().unwrap();
        assert!(alias.starts_with("codex-"));
        let args = json!({"agent":alias});
        if mode == "status" {
            api.denied("read", args)
        } else {
            assert_eq!(api.ok("read", args)["screen"], "agent online");
        }
        api.denied("send", task(alias, "wrong", "id"));
        let manual = config(json!({"discovery":"read","agents":{(alias):"absent"}}));
        assert_eq!(
            d.launch(Mode::Local, &manual).ok("status", json!({}))["agents"],
            json!({})
        );
    }
}

#[test]
fn collisions_and_duplicate_threads_are_excluded() {
    let d = Fixture::new();
    d.fake("codex");
    let mut a = agent("codex", THREAD);
    let mut b = a.clone();
    a["terminal_id"] = json!("term_10f2b");
    b["terminal_id"] = json!("term_2155e");
    d.listing(json!([a, b]));
    let api = d.launch(Mode::Local, &config(json!({"discovery":"read"})));
    api.denied("read", json!({"agent":"codex-57d3eac7"}));
    let mut other = agent("codex", "01901234-5678-789a-abcd-000000000124");
    d.listing(json!([a, b, other]));
    let api = d.launch(Mode::Local, &auto());
    let states = api.ok("status", json!({}));
    let ids = states["sendable"].as_array().unwrap();
    assert_eq!(ids.len(), 1);
    assert_ne!(ids[0], "wiki");
    other["agent_session"]["value"] = json!(THREAD);
    d.write("updated", json!({"result":{"agents":[other]}}).to_string());
    api.denied("read", json!({"agent":ids[0]}));
}

#[test]
fn unverified_and_blocked_conversations_cannot_receive_messages() {
    let d = Fixture::new();
    d.fake("codex");
    d.codex();
    let api = d.launch(Mode::Local, &auto());
    for mode in ["source", "missing", "blocked", "shell"] {
        let mut a = agent("codex", THREAD);
        match mode {
            "source" => a["agent_session"]["source"] = json!("unknown"),
            "missing" => a["agent_session"] = Value::Null,
            "blocked" => a["agent_status"] = json!("blocked"),
            _ => d.process(json!({"foreground_processes":[{"pid":1,"name":"zsh"}]})),
        }
        d.listing(json!([a]));
        let status = api.ok("status", json!({}));
        assert_eq!(status["sendable"], json!([]));
        for name in status["agents"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .chain(["wiki"])
        {
            api.denied("send", task(name, "bad", "one"))
        }
    }
    assert!(!d.path("calls").exists())
}

#[test]
fn volta_and_node_require_a_single_foreground_codex() {
    let d = Fixture::new();
    d.fake("codex");
    let api = d.launch(Mode::Local, &auto());
    let children = [
        json!({"pid":13,"name":"codex"}),
        json!({"pid":12,"name":"node","argv":["node","/bin/codex"]}),
        json!({"pid":11,"name":"volta-shim","argv0":"codex"}),
        json!({"pid":14,"name":"codex"}),
    ];
    for (group, expected) in [
        (&children[..3], json!(["wiki"])),
        (&children[..], json!([])),
    ] {
        d.process(
            json!({"shell_pid":10,"foreground_process_group_id":11,"foreground_processes":group}),
        );
        assert_eq!(api.ok("status", json!({}))["sendable"], expected);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn claude_stays_visible_while_caffeinate_runs() {
    let d = Fixture::new();
    d.fake("claude");
    let pid = std::process::id();
    d.write(
        &format!(".claude/sessions/{pid}.json"),
        json!({"sessionId":THREAD,"pid":pid}).to_string(),
    );
    let api = d.launch(Mode::Local, &auto());
    let mut helper = Command::new("/usr/bin/caffeinate")
        .args(["-i", "-t", "15"])
        .spawn()
        .unwrap();
    let mut group = json!({"foreground_process_group_id":pid,"foreground_processes":[
        {"pid":pid,"name":"claude.exe"},
        {"pid":helper.id(),"name":"caffeinate","argv":["caffeinate","-i","-t","15"]}
    ]});
    d.process(group.clone());
    let status = api.ok("status", json!({}));
    assert_eq!(status["agents"]["wiki"], "idle");
    assert_eq!(status["sendable"], json!(["wiki"]));
    assert_eq!(
        api.ok("read", json!({"agent":"wiki"}))["screen"],
        "agent online"
    );
    assert_eq!(
        api.ok("send", task("wiki", "계속", "next"))["delivery"],
        "submitted"
    );
    group["foreground_processes"][1]["argv"] = json!(["caffeinate", "-i", "-t", "15", "zsh"]);
    d.process(group);
    let hidden = api.ok("status", json!({}));
    helper.kill().unwrap();
    helper.wait().unwrap();
    assert_eq!(hidden["agents"], json!({}));
}

#[cfg(target_os = "macos")]
#[test]
fn unrelated_or_misidentified_caffeinate_never_unlocks_claude() {
    let d = Fixture::new();
    d.fake("claude");
    let api = d.launch(Mode::Local, &auto());
    for (pid, program, args) in [
        (4, "/usr/bin/caffeinate", &["-i", "-t", "15"][..]),
        (std::process::id(), "/bin/sleep", &["15"][..]),
    ] {
        d.write(
            &format!(".claude/sessions/{pid}.json"),
            json!({"sessionId":THREAD,"pid":pid}).to_string(),
        );
        let mut child = Command::new(program).args(args).spawn().unwrap();
        d.process(
            json!({"foreground_process_group_id":pid,"foreground_processes":[
                {"pid":pid,"name":"claude.exe"},
                {"pid":child.id(),"name":"caffeinate","argv":["caffeinate","-i","-t","15"]}
            ]}),
        );
        api.denied("read", json!({"agent":"wiki"}));
        api.denied("send", task("wiki", "wrong", "denied"));
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

#[test]
fn claude_requires_live_matching_session_and_idle_prompt() {
    let d = Fixture::new();
    d.fake("claude");
    let api = d.launch(Mode::Local, &auto());
    d.process(json!({"shell_pid":1,"foreground_process_group_id":11,"foreground_processes":[{"pid":13,"name":"node"},{"pid":12,"name":"claude.exe"},{"pid":11,"name":"volta-shim","argv0":"claude"}]}));
    for id in ["mismatch", THREAD] {
        d.write(
            ".claude/sessions/12.json",
            json!({"sessionId":id,"pid":12}).to_string(),
        );
        if id != THREAD {
            api.denied("send", task("wiki", "check", "one"));
        }
    }
    assert_eq!(api.ok("status", json!({}))["sendable"], json!(["wiki"]));
    let mut a = agent("claude", THREAD);
    a["agent_status"] = json!("done");
    d.listing(json!([a]));
    d.write("current", json!({"result":{"agent":a}}).to_string());
    assert_eq!(
        api.ok("send", task("wiki", "계속", "one"))["delivery"],
        "submitted"
    );
    assert_eq!(
        fs::read_to_string(d.path("calls")).unwrap(),
        "agent\np1\n계속\n"
    );
}

#[test]
fn malformed_claude_acknowledgement_stays_uncertain_on_retry() {
    let d = Fixture::new();
    d.fake("claude");
    d.write(
        ".claude/sessions/4.json",
        json!({"sessionId":THREAD,"pid":4}).to_string(),
    );
    d.write("reply", "[{}]");
    let api = d.launch(Mode::Local, &auto());
    let message = task("wiki", "check", "first");
    assert_eq!(api.ok("send", message.clone())["delivery"], "uncertain");
    d.write("reply", r#"{"result":{}}"#);
    assert_eq!(api.ok("send", message)["delivery"], "uncertain");
    assert_eq!(
        fs::read_to_string(d.path("calls")).unwrap(),
        "agent\np1\ncheck\n"
    );
}

#[test]
fn claude_replaced_after_discovery_cannot_receive_the_pending_prompt() {
    let d = Fixture::new();
    d.fake("claude");
    d.write(
        ".claude/sessions/4.json",
        json!({"sessionId":THREAD,"pid":4}).to_string(),
    );
    let api = d.launch(Mode::Local, &auto());
    assert_eq!(
        api.ok("overview", json!({}))["agents"]["wiki"]["sendable"],
        true
    );
    let mut replacement = agent("claude", THREAD);
    replacement["terminal_id"] = json!("replacement");
    d.write(
        "current",
        json!({"result":{"agent":replacement}}).to_string(),
    );
    api.denied("send", task("wiki", "이어서 작업", "first"));
    assert!(!d.path("calls").exists());
}

#[test]
fn local_queue_requires_alias_retries_missing_binary_and_never_duplicates() {
    let d = Fixture::new();
    let api = d.launch(Mode::Queue, &json!({"wiki":THREAD}));
    assert_eq!(
        api.tools(),
        ["codex_queue", "codex_result", "codex_threads"]
    );
    assert_eq!(
        api.ok("codex_threads", json!({})),
        json!({"threads":["wiki"]})
    );
    let args = task("wiki", "다음 작업", "job-1");
    api.denied("codex_queue", args.clone());
    d.codex();
    api.denied("codex_queue", task(THREAD, "wrong", "job-1"));
    let receipt = api.ok("codex_queue", args.clone());
    assert_eq!(receipt, json!({"receipt":"job-1","delivery":"queued"}));
    fs::remove_file(d.path("codex")).unwrap();
    assert_eq!(api.ok("codex_queue", args), receipt);
    api.denied("codex_queue", task("wiki", "other", "job-1"));
    assert_eq!(
        fs::read_to_string(d.path("calls")).unwrap(),
        format!("queue\n--thread\n{THREAD}\n--message\n다음 작업\n")
    );
}

#[test]
fn legacy_korean_receipt_survives_restart() {
    let d = Fixture::new();
    let db = rusqlite::Connection::open(d.path("local-queue.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE requests(id TEXT PRIMARY KEY, receipt TEXT, digest TEXT, created REAL, delivery TEXT);
    INSERT INTO requests VALUES ('one','one','04e156c03a5a834564794900728f818fcd519f4f26f0add11227e74d5e41684b',unixepoch(),'queued')").unwrap();
    let api = d.launch(Mode::Queue, &json!({"wiki":THREAD}));
    assert_eq!(
        api.ok("codex_queue", task("wiki", "후속 작업 확인 😀", "two")),
        json!({"receipt":"one","delivery":"queued"})
    );
}

#[test]
fn isolated_herdr_filters_shells_and_round_trips_korean() {
    for (kind, binary, prefix) in [("codex", "codex", ""), ("cursor", "cursor-agent", "lab_")] {
        let mut s = Isolated::new(kind, binary);
        s.cfg["tool_prefix"] = json!(prefix.trim_end_matches('_'));
        let api = s.d.launch(Mode::Local, &s.cfg);
        let read = format!("{prefix}read");
        assert_eq!(
            api.ok(&format!("{prefix}status"), json!({}))["agents"],
            json!({"wiki":"idle"})
        );
        api.denied(&read, json!({"agent":"hidden"}));
        reply(&api, &read, "agent online");
        for id in ["a", "b"] {
            assert_eq!(
                api.ok(&format!("{prefix}send"), task("wiki", "안녕", id)),
                json!({"receipt":"a","delivery":"submitted"})
            );
        }
        reply(&api, &read, "reply 1: 안녕");
        api.ok(&format!("{prefix}send"), task("wiki", "next", "next"));
        reply(&api, &read, "reply 2: next");
        let shell = serde_json::from_str::<Value>(&s.run(&["agent", "get", "hidden"])).unwrap();
        s.cfg["agents"]["wiki"] = shell["result"]["agent"]["terminal_id"].clone();
        s.d.launch(Mode::Local, &s.cfg)
            .denied(&read, json!({"agent":"wiki"}));
    }
}

#[test]
fn live_discovery_tracks_new_and_closed_agents_without_restart() {
    let mut s = Isolated::new("gemini", "gemini");
    s.cfg["discovery"] = json!("read");
    s.cfg["agents"] = json!({});
    s.cfg["writable"] = json!([]);
    let api = s.d.launch(Mode::Local, &s.cfg);
    let states = || {
        api.ok("status", json!({}))["agents"]
            .as_object()
            .unwrap()
            .clone()
    };
    let initial = states();
    let alias = initial.keys().next().unwrap();
    assert_eq!(initial.len(), 1);
    assert!(alias.starts_with("gemini-"));
    assert_eq!(
        api.ok("read", json!({"agent":alias}))["screen"],
        "agent online"
    );
    fs::copy(s.d.path("gemini"), s.d.path("claude")).unwrap();
    let new = s.add("second", "claude", "claude");
    let active = states();
    let extra = active.keys().find(|a| a.starts_with("claude-")).unwrap();
    assert_eq!(active.len(), 2);
    s.run(&["pane", "close", new["pane_id"].as_str().unwrap()]);
    assert_eq!(states(), initial);
    api.denied("read", json!({"agent":extra}));
}

#[test]
fn codex_resume_changes_destination_and_never_types_into_shell() {
    let mut s = Isolated::new("codex", "codex");
    s.cfg["discovery"] = json!("read");
    s.cfg["agents"] = json!({});
    s.cfg["writable"] = json!([]);
    s.cfg["session_send"] = json!(["codex"]);
    fs::rename(s.d.path("codex"), s.d.path("running-agent")).unwrap();
    s.d.codex();
    let api = s.d.launch(Mode::Local, &s.cfg);
    let available = || api.ok("status", json!({}))["sendable"].clone();
    assert_eq!(available(), json!([]));
    let mut old = String::new();
    for (id, rid) in [
        (THREAD, "first"),
        ("01901234-5678-789a-abcd-000000000124", "second"),
    ] {
        s.report(id);
        let name = available()[0].as_str().unwrap().to_string();
        if !old.is_empty() {
            assert_ne!(name, old);
            api.denied("send", task(&old, "no", "wrong"));
        }
        assert_eq!(
            api.ok("send", task(&name, "계속", rid))["delivery"],
            "queued"
        );
        assert_eq!(
            api.ok("read", json!({"agent":name}))["screen"],
            "agent online"
        );
        old = name;
    }
    let log = fs::read_to_string(s.d.path("calls")).unwrap();
    assert_eq!(log.matches("queue\n").count(), 2);
    assert!(log.contains(THREAD) && log.contains("01901234-5678-789a-abcd-000000000124"));
}

#[test]
fn a_manual_read_only_tab_blocks_automatic_delivery_to_its_duplicate() {
    let d = Fixture::new();
    d.fake("codex");
    d.codex();
    let a = agent("codex", THREAD);
    let mut b = a.clone();
    b["terminal_id"] = json!("t2");
    b["pane_id"] = json!("p2");
    d.listing(json!([a, b]));
    let mut cfg = auto();
    cfg["agents"] = json!({"manual":"t1"});
    let api = d.launch(Mode::Local, &cfg);
    assert_eq!(api.ok("status", json!({}))["sendable"], json!([]));
    api.ok("read", json!({"agent":"manual"}));
    api.denied("send", task("wiki", "wrong", "one"));
    assert!(!d.path("calls").exists());
}

#[test]
fn active_codex_accepts_queued_followups() {
    let d = Fixture::new();
    d.fake("codex");
    d.codex();
    let mut a = agent("codex", THREAD);
    a["agent_status"] = json!("working");
    d.listing(json!([a]));
    assert_eq!(
        d.launch(Mode::Local, &auto())
            .ok("send", task("wiki", "next", "one"))["delivery"],
        "queued"
    );
}
