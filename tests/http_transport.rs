//! Local-only transport integration tests. No real Discord or HIRAIYA credentials.
use hiraiya_tokimori::{
    api::{Api, Reply},
    config::Config,
    contracts::{canonical, sign},
};
use serde_json::json;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};
use url::Url;

struct Request {
    start: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}
fn read_request(stream: &TcpStream) -> Request {
    let mut reader = BufReader::new(stream);
    let mut start = String::new();
    reader.read_line(&mut start).unwrap();
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').unwrap();
        headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
    }
    let mut body = vec![
        0;
        headers
            .get("content-length")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    ];
    reader.read_exact(&mut body).unwrap();
    Request {
        start,
        headers,
        body,
    }
}
fn respond(mut stream: TcpStream, status: &str, body: &str, extra: &str) {
    write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",body.len()).unwrap();
}
fn config(origin: Url) -> Config {
    Config {
        token: "fixture-not-a-token".into(),
        app_id: 1,
        guild_id: 2,
        attendance_channel: 3,
        approval_channel: None,
        panel_message: None,
        api_origin: origin.clone(),
        app_origin: origin,
        shared_secret: "fixture-shared-secret-no-real-value".into(),
        bypass: None,
        timeout_ms: 2000,
        retries: 1,
        log_level: "info".into(),
    }
}
#[tokio::test]
async fn retry_preserves_exact_body_and_key_but_resigns() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let api = Api::new(&config(origin.clone())).unwrap();
    let t = thread::spawn(move || {
        let mut seen = vec![];
        for (status, body) in [
            (
                "503 Service Unavailable",
                r#"{"ok":false,"error":{"code":"STORAGE_UNAVAILABLE","message":"busy"}}"#,
            ),
            (
                "201 Created",
                r#"{"ok":true,"data":{"session":{"sessionId":"SES-fixture"}}}"#,
            ),
        ] {
            let (s, _) = listener.accept().unwrap();
            seen.push(read_request(&s));
            respond(s, status, body, "");
        }
        seen
    });
    let reply = api
        .post(
            "/api/bot/time-in",
            json!({"discordUserId":"123"}),
            "discord:42",
        )
        .await;
    assert!(matches!(reply, Reply::Confirmed(_)));
    let r = t.join().unwrap();
    assert_eq!(r[0].body, r[1].body);
    assert_eq!(r[0].headers["x-idempotency-key"], "discord:42");
    assert_eq!(
        r[0].headers["x-idempotency-key"],
        r[1].headers["x-idempotency-key"]
    );
    assert_ne!(r[0].headers["x-bot-nonce"], r[1].headers["x-bot-nonce"]);
    for req in r {
        assert!(req.start.starts_with("POST /api/bot/time-in "));
        let c = canonical(
            "POST",
            &origin.join("/api/bot/time-in").unwrap(),
            &req.headers["x-bot-timestamp"],
            &req.headers["x-bot-nonce"],
            Some("discord:42"),
            &req.body,
        );
        assert_eq!(
            req.headers["x-bot-signature"],
            sign("fixture-shared-secret-no-real-value", &c)
        );
    }
}
#[tokio::test]
async fn redirect_is_refused_and_no_pending_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let api = Api::new(&config(origin)).unwrap();
    let t = thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let req = read_request(&s);
        assert!(req.start.starts_with("GET /api/bot/progress"));
        respond(
            s,
            "302 Found",
            "{}",
            "Location: https://invalid.example/steal\r\n",
        );
    });
    assert!(matches!(
        api.get("/api/bot/progress").await,
        Reply::Failed { status: 302, .. }
    ));
    t.join().unwrap();
}
#[tokio::test]
async fn real_http_202_is_pending() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let api = Api::new(&config(origin)).unwrap();
    let t = thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let _ = read_request(&s);
        respond(
            s,
            "202 Accepted",
            r#"{"ok":true,"data":{"commandId":"CMD-abcdef12","state":"QUEUED"}}"#,
            "",
        );
    });
    assert!(matches!(
        api.post(
            "/api/bot/time-out",
            json!({"discordUserId":"123"}),
            "discord:1"
        )
        .await,
        Reply::Pending { .. }
    ));
    t.join().unwrap();
}
