use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::blocking::Response;
use sha2::{Digest, Sha256};

const ISSUER: &str = "https://work.example.org";
const RESOURCE: &str = "https://work.example.org/mcp";

fn cli(d: &Fixture, args: &[&str]) -> String {
    let out = d.command().arg("remote").args(args).output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn grant(d: &Fixture, api: &Api, client: &str, scope: &str) -> Value {
    let verifier = "a".repeat(64);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let mut params = json!({"client_id":client,"redirect_uri":CALLBACK,"code_challenge":challenge,"code_challenge_method":"S256","state":"state","resource":RESOURCE,"response_type":"code"});
    if !scope.is_empty() {
        params["scope"] = json!(scope);
    }
    let authorize = || {
        let r = api.get("/authorize").query(&params).send().unwrap();
        let path = r.headers()["location"]
            .to_str()
            .unwrap()
            .strip_prefix(ISSUER)
            .unwrap();
        assert!(path.starts_with("/approve/"));
        path.to_owned()
    };
    let path = authorize();
    let page = api.get(&path).send().unwrap();
    assert_eq!(page.headers()["referrer-policy"], "same-origin");
    let approve = |url: &str, key: &str, origin: &str| {
        api.post(url)
            .header("Origin", origin)
            .form(&[("key", key)])
            .send()
            .unwrap()
    };
    assert_eq!(approve(&path, "bad", ISSUER).status(), 403);
    let mut key = cli(d, &["pair"]);
    if scope.contains("send") {
        assert_eq!(approve(&path, &key, ISSUER).status(), 403);
        key = cli(d, &["pair", "--send"]);
    }
    assert_eq!(
        approve(&path, &key, "https://evil.example.org").status(),
        403
    );
    let res = approve(&path, &key, ISSUER);
    assert_eq!(res.status(), 303);
    let location = res.headers()["location"].to_str().unwrap();
    assert!(location.starts_with(&format!("{CALLBACK}?")));
    let url = url::Url::parse(location).unwrap();
    let fields: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(fields["state"], "state");
    assert_eq!(approve(&authorize(), &key, ISSUER).status(), 403);
    json!({"client_id":client,"redirect_uri":CALLBACK,"code":fields["code"],"code_verifier":verifier,"resource":RESOURCE,"grant_type":"authorization_code"})
}
fn exchange(api: &Api, body: &Value) -> Response {
    api.post("/token").form(body).send().unwrap()
}
fn tokens(api: &Api, body: &Value) -> Value {
    exchange(api, body)
        .error_for_status()
        .unwrap()
        .json()
        .unwrap()
}
fn refresh(client: &str, t: &Value) -> Value {
    json!({"client_id":client,"refresh_token":t["refresh_token"],"resource":RESOURCE,"grant_type":"refresh_token"})
}

#[test]
fn resource_and_authorization_metadata_and_missing_tokens() {
    let d = Fixture::new();
    let api = d.launch(Mode::Remote, &auto());
    for token in ["", "wrong"] {
        let req = api.post("/mcp");
        let req = if token.is_empty() {
            req
        } else {
            req.bearer_auth(token)
        };
        let res = req.send().unwrap();
        assert_eq!(res.status(), 401);
        assert!(
            res.headers()["www-authenticate"]
                .to_str()
                .unwrap()
                .contains(&format!(
                    "{ISSUER}/.well-known/oauth-protected-resource/mcp"
                ))
        );
    }
    let r = api
        .get("/.well-known/oauth-protected-resource/mcp")
        .send()
        .unwrap();
    assert_eq!(r.headers()["access-control-allow-origin"], "*");
    let doc = r.json::<Value>().unwrap();
    assert_eq!(doc["resource"], RESOURCE);
    assert_eq!(doc["scopes_supported"], json!(["read", "send"]));
    let meta = "/.well-known/oauth-authorization-server";
    assert_eq!(
        api.get(meta).send().unwrap().json::<Value>().unwrap()["token_endpoint_auth_methods_supported"],
        json!(["none"])
    );
    let mut api = api;
    api.host = "evil.example.org".into();
    assert_eq!(api.get(meta).send().unwrap().status(), 400);
}

#[test]
fn only_oauth_tokens_authorize_the_forwarded_mcp_endpoint() {
    let d = Fixture::new();
    let api = d.launch(Mode::Remote, &auto());
    let queue_key = fs::read_to_string(d.path("local-queue.secret")).unwrap();
    let list = |path: &str| {
        api.request(path, "tools/list", json!({}))
            .header("X-Forwarded-Proto", "https")
    };
    for key in [KEY, queue_key.trim()] {
        assert_eq!(list(&format!("/{key}/mcp")).send().unwrap().status(), 404);
        assert_eq!(list("/mcp").bearer_auth(key).send().unwrap().status(), 401);
    }
    let token = tokens(&api, &grant(&d, &api, CLIENT, "read"));
    assert_eq!(
        list("/mcp")
            .bearer_auth(token["refresh_token"].as_str().unwrap())
            .send()
            .unwrap()
            .status(),
        401
    );
    let response = list("/mcp")
        .bearer_auth(token["access_token"].as_str().unwrap())
        .send()
        .unwrap();
    assert_eq!(response.status(), 200);
    let tools = response.json::<Value>().unwrap()["result"]["tools"].clone();
    let mut names: Vec<_> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["overview", "read", "status"]);
}

#[test]
fn authorization_code_is_bound_to_pkce_resource_and_single_use() {
    let d = Fixture::new();
    let api = d.launch(Mode::Remote, &auto());
    let data = grant(&d, &api, CLIENT, "read");
    for (field, wrong) in [
        ("code_verifier", "b".repeat(64)),
        ("resource", format!("{ISSUER}/other")),
        ("redirect_uri", format!("{CALLBACK}bad")),
    ] {
        let mut invalid = data.clone();
        invalid[field] = json!(wrong);
        assert_eq!(exchange(&api, &invalid).status(), 400);
    }
    assert_eq!(tokens(&api, &data)["scope"], "read");
    assert_eq!(exchange(&api, &data).status(), 400);
}

#[test]
fn exact_callback_rotating_refresh_and_revocation_across_restart() {
    let d = Fixture::new();
    let api = d.launch(Mode::Remote, &auto());
    let register = |url: &str| {
        api.post("/register")
            .json(&json!({"redirect_uris":[url],"token_endpoint_auth_method":"none"}))
            .send()
            .unwrap()
    };
    assert_eq!(register(&format!("{CALLBACK}evil")).status(), 400);
    let info = register(CALLBACK).json::<Value>().unwrap();
    let client = info["client_id"].as_str().unwrap();
    let original = tokens(&api, &grant(&d, &api, client, "read send"));
    assert_eq!(original["scope"], "read send");
    let req = refresh(client, &original);
    drop(api);
    let api = d.launch(Mode::Remote, &auto());
    let next = tokens(&api, &req);
    assert_eq!(next["scope"], "read send");
    assert_eq!(exchange(&api, &req).status(), 400);
    cli(&d, &["revoke"]);
    assert_eq!(exchange(&api, &refresh(client, &next)).status(), 401);
    for t in [original, next] {
        assert_eq!(
            api.post("/mcp")
                .bearer_auth(t["access_token"].as_str().unwrap())
                .send()
                .unwrap()
                .status(),
            401
        );
    }
}

#[test]
fn new_consent_revokes_old_tokens_and_unexchanged_codes() {
    let d = Fixture::new();
    let api = d.launch(Mode::Remote, &auto());
    let old = tokens(&api, &grant(&d, &api, CLIENT, "read send"));
    let delayed = grant(&d, &api, CLIENT, "read send");
    let latest = tokens(&api, &grant(&d, &api, CLIENT, ""));
    assert_eq!(latest["scope"], "read");
    assert_eq!(
        api.post("/mcp")
            .bearer_auth(old["access_token"].as_str().unwrap())
            .send()
            .unwrap()
            .status(),
        401
    );
    assert_eq!(exchange(&api, &refresh(CLIENT, &old)).status(), 400);
    assert_eq!(exchange(&api, &delayed).status(), 400);
}

#[cfg(debug_assertions)]
#[test]
fn successful_refresh_restarts_ninety_days_but_access_still_expires_in_fifteen_minutes() {
    let d = Fixture::new();
    let clock = |seconds: u64| d.write("clock", (1800000000 + seconds).to_string());
    clock(0);
    let api = d.launch(Mode::Remote, &auto());
    let original = tokens(&api, &grant(&d, &api, CLIENT, "read"));
    assert_eq!(original["expires_in"], 900);
    clock(900);
    assert_eq!(
        api.post("/mcp")
            .bearer_auth(original["access_token"].as_str().unwrap())
            .send()
            .unwrap()
            .status(),
        401
    );
    const DAY: u64 = 86_400;
    clock(90 * DAY - 1);
    let next = tokens(&api, &refresh(CLIENT, &original));
    assert_eq!(next["expires_in"], 900);
    assert_eq!(next["scope"], "read");
    assert_eq!(exchange(&api, &refresh(CLIENT, &original)).status(), 400);
    clock(90 * DAY);
    let last = tokens(&api, &refresh(CLIENT, &next));
    assert_eq!(last["expires_in"], 900);

    let list_tools = || {
        api.request("/mcp", "tools/list", json!({}))
            .bearer_auth(last["access_token"].as_str().unwrap())
            .send()
            .unwrap()
            .status()
    };
    clock(90 * DAY + 899);
    assert_eq!(list_tools(), 200);
    clock(90 * DAY + 900);
    assert_eq!(list_tools(), 401);
    clock(180 * DAY - 1);
    let mut invalid = refresh(CLIENT, &last);
    invalid["scope"] = json!("read send");
    assert_eq!(exchange(&api, &invalid).status(), 400);
    clock(180 * DAY);
    assert_eq!(exchange(&api, &refresh(CLIENT, &last)).status(), 400);
}

#[test]
fn python_grants_survive_upgrade() {
    let d = Fixture::new();
    let db = rusqlite::Connection::open(d.path("oauth.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE grants(kind TEXT,digest TEXT PRIMARY KEY,expires REAL,data TEXT)",
    )
    .unwrap();
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 86400;
    for (kind, key, data) in [
        ("client", "legacy", json!({"scope":"read send"})),
        (
            "refresh",
            "fixture",
            json!({"client_id":"legacy","scopes":["read","send"],"resource":RESOURCE,"expires_at":expires}),
        ),
    ] {
        db.execute(
            "INSERT INTO grants VALUES(?,?,?,?)",
            rusqlite::params![
                kind,
                format!("{:x}", Sha256::digest(key)),
                expires,
                data.to_string()
            ],
        )
        .unwrap();
    }
    let mut api = d.launch(Mode::Remote, &auto());
    let t = tokens(
        &api,
        &refresh("legacy", &json!({"refresh_token":"fixture"})),
    );
    assert_eq!(t["scope"], "read send");
    api.bearer = Some(t["access_token"].as_str().unwrap().into());
    assert_eq!(
        api.tools(),
        ["overview", "read", "result", "send", "status"]
    );
}

#[test]
fn real_herdr_requires_write_scope_even_for_writable_agent() {
    let mut s = Isolated::new("codex", "codex");
    s.cfg["session_send"] = json!(["codex"]);
    s.cfg["discovery"] = json!("read");
    let mut api = s.d.launch(Mode::Remote, &s.cfg);
    let read = tokens(&api, &grant(&s.d, &api, CLIENT, "read"));
    api.bearer = Some(read["access_token"].as_str().unwrap().into());
    assert_eq!(api.ok("status", json!({}))["sendable"], json!([]));
    assert_eq!(
        api.ok("overview", json!({}))["agents"]["wiki"]["sendable"],
        false
    );
    api.denied("send", task("wiki", "blocked", "a"));
    let screen = api.ok("read", json!({"agent":"wiki"}));
    assert_eq!(screen["screen"], "agent online");
    let send_token = tokens(&api, &grant(&s.d, &api, CLIENT, "read send"));
    api.bearer = Some(send_token["access_token"].as_str().unwrap().into());
    assert_eq!(
        api.ok("send", task("wiki", "ok", "b"))["delivery"],
        "submitted"
    );
    reply(&api, "read", "reply 1: ok");
    assert_eq!(api.ok("result", json!({}))["delivery"], "submitted");
    let read = tokens(&api, &grant(&s.d, &api, CLIENT, "read"));
    api.bearer = Some(read["access_token"].as_str().unwrap().into());
    api.denied("result", json!({"request_id":"b"}));
}

#[test]
fn oauth_and_direct_receipts_stay_separate_without_double_delivery() {
    let d = Fixture::new();
    d.fake("codex");
    d.codex();
    let local = d.launch(Mode::Local, &auto());
    let mut oauth = d.launch(Mode::Remote, &auto());
    let grant = tokens(&oauth, &grant(&d, &oauth, CLIENT, "read send"));
    oauth.bearer = Some(grant["access_token"].as_str().unwrap().into());
    oauth.ok("send", task("wiki", "first", "remote"));
    local.ok("send", task("wiki", "second", "local"));
    assert_eq!(oauth.ok("result", json!({}))["receipt"], "remote");
    assert_eq!(local.ok("result", json!({}))["receipt"], "local");
    oauth.denied("result", json!({"request_id":"local"}));
    local.denied("result", json!({"request_id":"remote"}));
    oauth.denied("send", task("wiki", "second", "replay"));
    assert_eq!(
        fs::read_to_string(d.path("calls"))
            .unwrap()
            .matches("queue\n")
            .count(),
        2
    );
}

#[cfg(debug_assertions)]
#[test]
fn registered_client_tracks_repeated_refresh_across_restart_without_scope_escalation() {
    let d = Fixture::new();
    let day = |n: u64| d.write("clock", (1_800_000_000 + n * 86_400).to_string());
    day(0);
    let api = d.launch(Mode::Remote, &auto());
    let registration: Value = api
        .post("/register")
        .json(&json!({"redirect_uris":[CALLBACK],"token_endpoint_auth_method":"none"}))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .unwrap();
    let client = registration["client_id"].as_str().unwrap();
    let original = tokens(&api, &grant(&d, &api, client, "read send"));
    day(89);
    let mut narrow = refresh(client, &original);
    narrow["scope"] = json!("read");
    let next = tokens(&api, &narrow);
    assert_eq!(next["scope"], "read");
    drop(api);

    day(178);
    let api = d.launch(Mode::Remote, &auto());
    let mut invalid = refresh(client, &next);
    invalid["scope"] = json!("read send");
    assert_eq!(exchange(&api, &invalid).status(), 400);
    let last = tokens(&api, &refresh(client, &next));
    assert_eq!(last["scope"], "read");
    assert_eq!(last["expires_in"], 900);
    drop(api);

    day(267);
    let api = d.launch(Mode::Remote, &auto());
    day(268);
    let expired = exchange(&api, &refresh(client, &last));
    assert_eq!(expired.status(), 400);
    assert_eq!(expired.json::<Value>().unwrap()["error"], "invalid_grant");
}

#[test]
fn rotating_the_default_key_preserves_queue_and_oauth_access() {
    let d = Fixture::new();
    let api = d.launch(Mode::Remote, &auto());
    let token = tokens(&api, &grant(&d, &api, CLIENT, "read send"));
    drop(api);
    let old_path = d.launch(Mode::Local, &auto()).path;
    let queue_path = d.launch(Mode::Queue, &json!({"docs":THREAD})).path;
    assert!(d.command().arg("rotate").status().unwrap().success());

    let local = d.launch(Mode::Local, &auto());
    assert_eq!(
        local
            .request(&old_path, "tools/list", json!({}))
            .send()
            .unwrap()
            .status(),
        404
    );
    assert!(!local.tools().is_empty());
    let queue = d.launch(Mode::Queue, &json!({"docs":THREAD}));
    assert_eq!(queue.path, queue_path);
    assert!(queue.tools().iter().any(|name| name == "codex_queue"));
    let mut api = d.launch(Mode::Remote, &auto());
    api.bearer = Some(token["access_token"].as_str().unwrap().into());
    assert_eq!(
        api.tools(),
        ["overview", "read", "result", "send", "status"]
    );
}
