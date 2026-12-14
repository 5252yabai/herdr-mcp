mod support;
use serde_json::json;
use support::*;

#[test]
fn new_and_legacy_prefixes() {
    for (machine, prefix) in [
        ("작업실", Some("")),
        ("studio-01", Some("")),
        ("home", None),
        ("work", None),
    ] {
        let dir = Fixture::new();
        let mut cfg = json!({"machine":machine,"agents":{}});
        if let Some(name) = prefix {
            cfg["tool_prefix"] = json!(name)
        }
        let api = dir.launch(Mode::Local, &cfg);
        let p = if prefix.is_some() {
            String::new()
        } else {
            format!("{machine}_")
        };
        assert_eq!(api.initialize()["serverInfo"]["name"], machine);
        assert_eq!(
            api.tools(),
            vec![
                format!("{p}overview"),
                format!("{p}read"),
                format!("{p}status")
            ]
        );
        assert_eq!(
            api.ok(&format!("{p}status"), json!({})),
            json!({"machine":machine,"agents":{}})
        );
    }
}

use serde_json::Value;
use std::{fs, process::Command, thread, time::Duration};

fn config(extra: Value) -> Value {
    let mut v = json!({"machine":"studio","tool_prefix":"","agents":{}});
    let Value::Object(extra) = extra else {
        panic!("Expected config fields")
    };
    v.as_object_mut().unwrap().extend(extra);
    v
}

#[test]
fn prefixed_tools_keep_their_inputs_and_only_accept_the_advertised_names() {
    let d = Fixture::new();
    d.fake("codex");
    d.codex();
    let mut cfg = auto();
    cfg["tool_prefix"] = json!("team_lab");
    let api = d.launch(Mode::Local, &cfg);
    let tools = api.definitions();
    let send_fields = &["agent", "message", "request_id"][..];
    let expected = [
        ("overview", &["project"][..], &[][..]),
        ("status", &[], &[]),
        ("read", &["agent"], &["agent"]),
        ("result", &["request_id"], &[]),
        ("send", send_fields, send_fields),
    ];
    assert_eq!(tools.len(), expected.len());
    for (name, fields, required) in expected {
        let full = format!("team_lab_{name}");
        let tool = tools.iter().find(|t| t["name"] == full).unwrap();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["required"], json!(required));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(
            schema["properties"].as_object().unwrap().len(),
            fields.len()
        );
        for field in fields {
            assert_eq!(schema["properties"][field]["type"], "string");
        }
    }
    let message = task("wiki", "확인", "receipt");
    for unavailable in ["send", "lab_send", "team_lab_codex_queue", "codex_queue"] {
        api.denied(unavailable, message.clone());
    }
    assert_eq!(api.ok("team_lab_send", message)["delivery"], "queued");
    api.denied("result", json!({}));
    assert_eq!(api.ok("team_lab_result", json!({}))["receipt"], "receipt");
}

#[test]
fn init_supports_hostname_alias_and_optional_prefix() {
    let name = String::from_utf8(
        Command::new("/bin/hostname")
            .arg("-s")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    for (args, machine, tool) in [
        (vec![], name.trim(), "status"),
        (vec!["작업실", "--prefix", "lab"], "작업실", "lab_status"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let init = || {
            Command::new(BIN)
                .arg("init")
                .args(&args)
                .env("HOME", home.path())
                .output()
                .unwrap()
        };
        assert!(init().status.success());
        let root = home.path().join(".config/herdr-mcp");
        let dir = Fixture::new();
        let key = fs::read(root.join("secret")).unwrap();
        assert!(!init().status.success());
        assert_eq!(fs::read(root.join("secret")).unwrap(), key);
        dir.write("secret", key);
        let cfg: Value =
            serde_json::from_slice(&fs::read(root.join("config.json")).unwrap()).unwrap();
        assert!(cfg.get("public_host").is_none());
        let api = dir.launch(Mode::Local, &cfg);
        assert_eq!(
            api.ok(tool, json!({})),
            json!({"machine":machine,"agents":{}})
        );
    }
}

#[test]
fn legacy_public_host_cannot_enable_a_secret_endpoint() {
    let d = Fixture::new();
    let mut cfg = config(json!({"public_host":"home.example.org"}));
    d.write("config.json", cfg.to_string());
    let output = d.command().arg("url").output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("public_host"));
    rejected(&d, &["serve"]);
    rejected(&d, &["remote", "serve"]);

    cfg["public_host"] = Value::Null;
    d.write("config.json", cfg.to_string());
    for args in [vec!["url"], vec!["url", "--local"]] {
        let url = d.command().args(args).output().unwrap();
        assert!(url.status.success());
        assert_eq!(
            String::from_utf8(url.stdout).unwrap().trim(),
            format!("http://127.0.0.1:8040/{KEY}/mcp")
        );
    }
}

#[test]
fn invalid_configuration_is_rejected_before_listening() {
    for change in [
        json!({"machine":"  "}),
        json!({"machine":"a\nb"}),
        json!({"tool_prefix":null}),
        json!({"tool_prefix":"a b"}),
        json!({"tool_prefix":"a".repeat(58)}),
        json!({"discovery":"true"}),
        json!({"session_send":["codex"],"discovery":"status"}),
        json!({"session_send":"codex"}),
        json!({"session_send":["shell"]}),
        json!({"session_send":["codex"],"session_aliases":{"wiki":"not-a-uuid"}}),
    ] {
        let d = Fixture::new();
        let mut cfg = config(json!({"discovery":"read"}));
        cfg.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        d.write("config.json", cfg.to_string());
        rejected(&d, &["serve"]);
    }
    for key in [
        String::new(),
        "changeme".into(),
        format!("{KEY}{{anything:path}}"),
    ] {
        let d = Fixture::new();
        d.write("config.json", config(json!({})).to_string());
        d.write("secret", key);
        rejected(&d, &["serve"])
    }
}
fn rejected(d: &Fixture, service: &[&str]) {
    let mut child = d
        .command()
        .args(service)
        .args(["--port", "0"])
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..1000 {
        if let Some(exit) = child.try_wait().unwrap() {
            assert_eq!(exit.code(), Some(1));
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("expected invalid startup to fail")
}

#[test]
fn secret_endpoint_checks_host_origin_path_and_queue_isolation() {
    let d = Fixture::new();
    for mut api in [
        d.launch(Mode::Local, &config(json!({"public_host":null}))),
        d.launch(Mode::Queue, &json!({})),
    ] {
        let queue = api.tools().iter().any(|k| k == "codex_queue");
        let path = if queue {
            format!("/{KEY}/mcp")
        } else {
            "/wrong/mcp".into()
        };
        assert_eq!(
            api.request(&path, "tools/list", json!({}))
                .send()
                .unwrap()
                .status(),
            404
        );
        assert!(
            api.request(&api.path, "tools/list", json!({}))
                .header("Origin", "https://evil.example.org")
                .send()
                .unwrap()
                .status()
                .is_client_error()
        );
        assert_eq!(
            api.request(&api.path, "tools/list", json!({}))
                .send()
                .unwrap()
                .status(),
            200
        );
        api.host = HOST.into();
        assert!(
            api.request(&api.path, "tools/list", json!({}))
                .send()
                .unwrap()
                .status()
                .is_client_error()
        );
    }
}

#[test]
fn validates_message_request_id_and_write_permission() {
    let d = Fixture::new();
    d.fake("codex");
    let api = d.launch(Mode::Local, &manual());
    for msg in [
        "  ",
        "yes\nnext",
        " /exit",
        "!command",
        "\x1b[A",
        "-h",
        &"a".repeat(1001),
    ] {
        api.denied("send", task("wiki", msg, "ok"));
    }
    for key in ["", "id/1", &"a".repeat(65)] {
        api.denied("send", task("wiki", "hello", key));
    }
    let mut cfg = manual();
    cfg["writable"] = json!([]);
    d.launch(Mode::Local, &cfg)
        .denied("send", task("wiki", "check", "id"));
    let mut a = agent("codex", THREAD);
    a["agent_status"] = json!("blocked");
    d.listing(json!([a]));
    api.denied("send", task("wiki", "yes", "id"));
    assert!(!d.path("calls").exists());
    d.listing(json!([agent("codex", THREAD)]));
    assert_eq!(
        api.ok("send", task("wiki", &"a".repeat(1000), &"a".repeat(64)))["delivery"],
        "submitted"
    );
}

#[test]
fn concurrent_and_restarted_sends_keep_first_receipt() {
    let d = Fixture::new();
    d.fake("codex");
    let first = {
        let api = d.launch(Mode::Local, &manual());
        thread::scope(|s| {
            let pending: Vec<_> = (0..3)
                .map(|i| {
                    let api = &api;
                    s.spawn(move || api.ok("send", task("wiki", "동시 요청", &format!("id-{i}"))))
                })
                .collect();
            let results: Vec<_> = pending.into_iter().map(|p| p.join().unwrap()).collect();
            assert!(results.iter().all(|v| v == &results[0]));
            results[0].clone()
        })
    };
    let api = d.launch(Mode::Local, &manual());
    for id in ["id-1", "new"] {
        assert_eq!(api.ok("send", task("wiki", "동시 요청", id)), first);
        api.denied("send", task("wiki", "changed", id));
    }
    assert_eq!(
        fs::read_to_string(d.path("calls")).unwrap(),
        "pane\np1\n동시 요청\n"
    );
}

#[cfg(debug_assertions)]
#[test]
fn identical_messages_are_deduplicated_for_five_minutes() {
    let d = Fixture::new();
    d.fake("codex");
    d.write("clock", "1000");
    let api = d.launch(Mode::Local, &manual());
    for (time, id, receipt) in [
        (1000, "initial", "initial"),
        (1299, "before", "initial"),
        (1300, "after", "after"),
        (1601, "initial", "initial"),
    ] {
        d.write("clock", time.to_string());
        assert_eq!(
            api.ok("send", task("wiki", "hello", id))["receipt"],
            receipt
        );
    }
}

#[test]
fn disconnected_delivery_stays_uncertain() {
    let d = Fixture::new();
    d.fake("codex");
    d.write("fail", "");
    let api = d.launch(Mode::Local, &manual());
    for _ in 0..2 {
        assert_eq!(
            api.ok("send", task("wiki", "check", "one")),
            json!({"receipt":"one","delivery":"uncertain"})
        )
    }
    assert_eq!(
        fs::read_to_string(d.path("calls")).unwrap().lines().count(),
        3
    );
}

#[test]
fn status_and_receipt_remain_available_until_delivery_is_acknowledged() {
    let d = Fixture::new();
    d.fake("codex");
    d.write("wait", "");
    let api = d.launch(Mode::Local, &manual());
    thread::scope(|s| {
        let pending = s.spawn(|| api.ok("send", task("wiki", "hello", "one")));
        for _ in 0..1000 {
            if d.path("calls").exists() {
                break;
            }
            thread::sleep(Duration::from_millis(10))
        }
        assert!(d.path("calls").exists());
        assert_eq!(api.ok("status", json!({}))["agents"]["wiki"], "idle");
        let request = json!({"request_id":"one"});
        assert_eq!(api.ok("result", request.clone())["delivery"], "uncertain");
        assert!(!pending.is_finished());
        fs::remove_file(d.path("wait")).unwrap();
        assert_eq!(pending.join().unwrap()["delivery"], "submitted");
        assert_eq!(api.ok("result", request)["delivery"], "submitted");
    });
}

#[test]
fn terminal_checks_and_screen_limit() {
    let d = Fixture::new();
    d.fake("codex");
    d.process(json!({"shell_pid":1,"foreground_processes":[{"name":"codex","pid":4}]}));
    let api = d.launch(Mode::Local, &manual());
    let visible = "x".repeat(1999) + "끝";
    d.write("screen", format!("older{visible}"));
    assert_eq!(api.ok("read", json!({"agent":"wiki"}))["screen"], visible);
    api.denied("send", task("wiki", "wrong pane", "one"));
    d.write(
        "changed",
        json!({"result":{"process_info":{"foreground_processes":[{"name":"codex","pid":5}]}}})
            .to_string(),
    );
    api.denied("read", json!({"agent":"wiki"}));
    fs::remove_file(d.path("process")).unwrap();
    api.denied("status", json!({}));
}

#[test]
fn done_requires_confirmed_idle_and_no_blocker() {
    let d = Fixture::new();
    d.fake("codex");
    let mut a = agent("codex", THREAD);
    a["agent_status"] = json!("done");
    d.listing(json!([a]));
    let api = d.launch(Mode::Local, &manual());
    for (field, value) in [
        ("visible_blocker", json!(true)),
        ("state", json!("blocked")),
        ("visible_idle", json!(false)),
        ("visible_working", json!(true)),
    ] {
        let mut state = json!({"agent":"codex","manifest_source":"local","state":"idle","visible_idle":true,"visible_working":false,"visible_blocker":false});
        state[field] = value;
        d.write("explain", state.to_string());
        api.denied("send", task("wiki", "ok", "request"));
    }
    assert!(!d.path("calls").exists());
    d.write("explain",json!({"agent":"codex","manifest_source":"local","state":"idle","visible_idle":true,"visible_working":false,"visible_blocker":false}).to_string());
    assert_eq!(
        api.ok("send", task("wiki", "ok", "request"))["delivery"],
        "submitted"
    );
}

#[path = "contracts/auth.rs"]
mod auth;
#[path = "contracts/sessions.rs"]
mod sessions;

#[test]
fn overview_returns_bounded_previews_only_for_shared_screens() {
    let d = Fixture::new();
    d.fake("codex");
    let tail = "작".repeat(400);
    d.write("screen", format!("omitted{tail}"));
    let api = d.launch(Mode::Local, &auto());
    let v = api.ok("overview", json!({}));
    assert_eq!(v["machine"], "studio");
    assert_eq!(v["agents"]["wiki"]["state"], "idle");
    assert_eq!(v["agents"]["wiki"]["preview"], tail);
    assert_eq!(v["agents"]["wiki"]["sendable"], true);
    d.write("changed", "invalid");
    let restricted = d
        .launch(Mode::Local, &config(json!({"discovery":"status"})))
        .ok("overview", json!({}));
    let state = restricted["agents"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    assert_eq!(state["state"], "idle");
    assert!(state.get("preview").is_none());
    assert!(d.path("changed").exists());
    assert!(
        api.ok("overview", json!({}))["agents"]
            .as_object()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn project_lookup_keeps_same_named_sessions_distinct_and_hides_paths() {
    let d = Fixture::new();
    d.fake("codex");
    let mut a = agent("codex", THREAD);
    a["cwd"] = json!("/private/team/wiki");
    a["tab_id"] = json!("tab-1");
    let mut b = agent("codex", "01901234-5678-789a-abcd-000000000124");
    b["terminal_id"] = json!("t2");
    b["pane_id"] = json!("p2");
    b["foreground_cwd"] = json!("/elsewhere/wiki");
    d.listing(json!([a, b]));
    let api = d.launch(Mode::Local, &auto());
    let result = api.ok("overview", json!({"project":"wiki"}));
    assert_eq!(result["agents"].as_object().unwrap().len(), 2);
    assert_eq!(result["agents"]["wiki"]["project"], "wiki");
    assert_eq!(result["agents"]["wiki"]["title"], "Review");
    assert!(!result.to_string().contains("/private"));
    assert_eq!(
        api.ok("overview", json!({"project":"other"}))["agents"],
        json!({})
    );
    let private = d
        .launch(Mode::Local, &config(json!({"discovery":"status"})))
        .ok("overview", json!({}));
    assert!(!private.to_string().contains("wiki"));
    assert!(!private.to_string().contains("Review"));
}

#[test]
fn disabling_delivery_hides_and_denies_existing_receipts() {
    let d = Fixture::new();
    d.fake("codex");
    let mut cfg = manual();
    let api = d.launch(Mode::Local, &cfg);
    api.ok("send", task("wiki", "check", "one"));
    assert_eq!(api.ok("result", json!({}))["receipt"], "one");
    drop(api);
    cfg["writable"] = json!([]);
    let read_only = d.launch(Mode::Local, &cfg);
    assert_eq!(read_only.tools(), ["overview", "read", "status"]);
    read_only.denied("result", json!({"request_id":"one"}));
    read_only.denied("result", json!({}));
}

#[test]
fn retrying_an_older_message_keeps_the_latest_original_receipt() {
    let d = Fixture::new();
    d.fake("codex");
    let api = d.launch(Mode::Local, &manual());
    api.ok("send", task("wiki", "first", "a"));
    api.ok("send", task("wiki", "second", "b"));
    api.ok("send", task("wiki", "first", "retry"));
    assert_eq!(
        api.ok("result", json!({"request_id":"retry"}))["receipt"],
        "a"
    );
    assert_eq!(api.ok("result", json!({}))["receipt"], "b");
}

#[test]
fn receipt_is_not_completion_and_never_follows_a_replaced_agent() {
    let d = Fixture::new();
    d.fake("codex");
    d.codex();
    let api = d.launch(Mode::Local, &auto());
    api.denied("result", json!({"request_id":"missing"}));
    api.ok("send", task("wiki", "check", "one"));
    api.ok("send", task("wiki", "check", "duplicate"));
    let result = api.ok("result", json!({"request_id":"duplicate"}));
    assert_eq!(result["receipt"], "one");
    assert_eq!(result["delivery"], "queued");
    assert_eq!(result["agent_state"], "idle");
    assert_eq!(result["execution"], "unknown");
    assert_eq!(result["agent"], "wiki");
    assert!(!result.to_string().contains(THREAD));
    assert_eq!(api.ok("result", json!({})), result);
    drop(api);
    let mut cfg = auto();
    let new = "01901234-5678-789a-abcd-000000000124";
    cfg["session_aliases"]["wiki"] = json!(new);
    d.listing(json!([agent("codex", new)]));
    let replaced = d.launch(Mode::Local, &cfg);
    replaced.denied("result", json!({"request_id":"one"}));
    replaced.denied("result", json!({}));
}

#[path = "contracts/tracking.rs"]
mod tracking;

#[test]
fn overview_distinguishes_a_failed_preview_from_a_limit_or_excluded_shell() {
    let d = Fixture::new();
    d.fake("codex");
    let mut cfg = manual();
    let mut list = vec![];
    for i in 0..18 {
        let mut a = agent(if i == 0 { "zsh" } else { "codex" }, THREAD);
        let key = format!("tab-{i:02}");
        a["terminal_id"] = json!(key);
        a["pane_id"] = json!(key);
        cfg["agents"][&key] = json!(key);
        list.push(a);
    }
    d.listing(json!(list));
    let api = d.launch(Mode::Local, &cfg);
    let view = api.ok("overview", json!({}));
    let rows = view["agents"].as_object().unwrap();
    assert_eq!(rows.len(), 17);
    assert_eq!(
        rows.values().filter(|v| v.get("preview").is_some()).count(),
        16
    );
    assert!(rows["tab-17"].get("preview").is_none());
    assert!(rows["tab-17"].get("preview_unavailable").is_none());
    d.listing(json!([agent("codex", THREAD)]));
    fs::remove_file(d.path("screen")).unwrap();
    let partial = api.ok("overview", json!({}));
    assert_eq!(partial["agents"]["wiki"]["preview_unavailable"], true);
    assert_eq!(partial["agents"]["wiki"]["state"], "idle");
}

#[test]
fn local_services_refuse_forwarded_requests_even_with_a_local_host_header() {
    let d = Fixture::new();
    for api in [
        d.launch(Mode::Local, &config(json!({}))),
        d.launch(Mode::Queue, &json!({})),
    ] {
        for (header, value) in [
            ("Forwarded", "for=192.0.2.1"),
            ("X-Forwarded-For", "192.0.2.1"),
            ("X-Forwarded-Host", HOST),
            ("X-Forwarded-Proto", "https"),
            ("X-Real-IP", "192.0.2.1"),
        ] {
            let response = api
                .request(&api.path, "tools/list", json!({}))
                .header(header, value)
                .send()
                .unwrap();
            assert_eq!(response.status(), 403, "{header}");
        }
        assert!(!api.tools().is_empty());
    }
}
