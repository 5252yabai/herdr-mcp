use super::*;
use serde_json::Value;
use std::{os::unix::net::UnixListener, thread, time::Duration};
use tokio_tungstenite::tungstenite::{Message, accept};

fn daemon(d: &Fixture, lose_ack: bool) -> thread::JoinHandle<()> {
    let dir = d.path(".codex/app-server-control");
    std::fs::create_dir_all(&dir).unwrap();
    let server = UnixListener::bind(dir.join("app-server-control.sock")).unwrap();
    thread::spawn(move || {
        let mut key = Value::Null;
        for state in ["add", "queued", "unknown", "inProgress", "completed"] {
            let (stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut ws = accept(stream).unwrap();
            loop {
                let Ok(msg) = ws.read() else { break };
                let r: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
                let p = &r["params"];
                let method = r["method"].as_str().unwrap();
                if method.starts_with("thread/") {
                    assert_eq!(p["threadId"], THREAD);
                }
                let body = match method {
                    "initialize" => json!({"userAgent":"codex"}),
                    "initialized" => continue,
                    "thread/queue/add" => {
                        assert_eq!(state, "add");
                        assert_eq!(p["input"][0]["text"], "probe");
                        key = p["clientUserMessageId"].clone();
                        assert!(uuid::Uuid::parse_str(key.as_str().unwrap()).is_ok());
                        if lose_ack {
                            return;
                        }
                        json!({"queuedSubmission":{"id":"different","clientUserMessageId":key}})
                    }
                    "thread/queue/list" if state == "queued" => {
                        json!({"data":[{"clientUserMessageId":key}]})
                    }
                    "thread/queue/list" => json!({"data":[]}),
                    "thread/turns/list" => {
                        let mut turns = vec![
                            json!({"status":"completed","items":[{"type":"userMessage","clientId":"other"},{"type":"agentMessage","clientId":key,"text":"private"}]}),
                        ];
                        if matches!(state, "inProgress" | "completed") {
                            turns.push(json!({"status":state,"items":[{"type":"userMessage","clientId":key}]}));
                        }
                        json!({"data":turns})
                    }
                    _ => panic!("unexpected {method}"),
                };
                ws.send(Message::Text(
                    json!({"id":r["id"],"result":body}).to_string().into(),
                ))
                .unwrap();
            }
        }
    })
}

#[test]
fn only_the_matching_user_message_can_complete_a_request() {
    let d = Fixture::new();
    d.codex();
    let server = daemon(&d, false);
    let api = d.launch(json!({"wiki":THREAD}), "queue");
    assert_eq!(
        api.ok("codex_queue", send("probe", "one"))["delivery"],
        "queued"
    );
    assert!(!d.path("calls").exists());
    for state in ["queued", "unknown", "working", "completed", "completed"] {
        let r = api.ok("codex_result", json!({"request_id":"one"}));
        assert_eq!(r["execution"], state);
        assert!(!r.to_string().contains("private"));
    }
    server.join().unwrap();
}

#[test]
fn lost_ack_never_retries_through_cli() {
    let d = Fixture::new();
    d.fake("codex");
    d.codex();
    let server = daemon(&d, true);
    let api = d.start(auto());
    for _ in 0..2 {
        assert_eq!(
            api.ok("send", send("probe", "one"))["delivery"],
            "uncertain"
        );
    }
    assert!(!d.path("calls").exists());
    server.join().unwrap();
}
