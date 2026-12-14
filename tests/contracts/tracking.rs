use super::*;
use serde_json::Value;
use std::{os::unix::net::UnixListener, thread, time::Duration};
use tokio_tungstenite::tungstenite::{Message, accept};

fn daemon(d: &Fixture, end: &'static str) -> thread::JoinHandle<()> {
    let dir = d.path(".codex/app-server-control");
    std::fs::create_dir_all(&dir).unwrap();
    let server = UnixListener::bind(dir.join("app-server-control.sock")).unwrap();
    thread::spawn(move || {
        let mut key = Value::Null;
        for state in ["add", "queued", "unknown", "inProgress", end] {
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
                        if end == "unsupported" {
                            ws.send(Message::Text(json!({"id":r["id"],"error":{"code":-32601,"message":"unsupported"}}).to_string().into())).unwrap();
                            return;
                        }
                        if end == "lost" {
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
                        if state == end && p.get("cursor").is_none() {
                            json!({"data":turns,"nextCursor":"more"})
                        } else {
                            if state == "inProgress" || state == end {
                                turns.push(json!({"status":state,"items":[{"type":"userMessage","clientId":key}]}));
                            }
                            json!({"data":turns})
                        }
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
    for end in ["completed", "failed", "interrupted"] {
        let d = Fixture::new();
        d.codex();
        let server = daemon(&d, end);
        let api = d.launch(Mode::Queue, &json!({"wiki":THREAD}));
        assert_eq!(
            api.ok("codex_queue", task("wiki", "probe", "one"))["delivery"],
            "queued"
        );
        assert!(!d.path("calls").exists());
        for state in ["queued", "unknown", "working", end, end] {
            let r = api.ok("codex_result", json!({"request_id":"one"}));
            assert_eq!(r["execution"], state);
            assert!(!r.to_string().contains("private"));
        }
        server.join().unwrap();
    }
}

#[test]
fn lost_ack_never_retries_through_cli() {
    let d = Fixture::new();
    d.fake("codex");
    d.codex();
    let server = daemon(&d, "lost");
    let api = d.launch(Mode::Local, &auto());
    for _ in 0..2 {
        assert_eq!(
            api.ok("send", task("wiki", "probe", "one"))["delivery"],
            "uncertain"
        );
    }
    assert!(!d.path("calls").exists());
    server.join().unwrap();
}

#[test]
fn unsupported_queue_method_falls_back_exactly_once() {
    let d = Fixture::new();
    d.codex();
    let server = daemon(&d, "unsupported");
    let api = d.launch(Mode::Queue, &json!({"wiki":THREAD}));
    assert_eq!(
        api.ok("codex_queue", task("wiki", "probe", "one"))["delivery"],
        "queued"
    );
    server.join().unwrap();
    assert_eq!(
        std::fs::read_to_string(d.path("calls"))
            .unwrap()
            .matches("queue\n")
            .count(),
        1
    );
}
