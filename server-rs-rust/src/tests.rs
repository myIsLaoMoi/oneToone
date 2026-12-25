use super::*;
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::ConnectInfo,
    http::{HeaderMap, Request},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{fs, path::PathBuf};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};
use tower::ServiceExt;

const MB: usize = 1024 * 1024;
const CREATE: &str = "/api/transfers";
const JOIN: &str = "/api/transfers/join";
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Client {
    app: App,
    api: Router,
    _tmp: Temp,
}
impl Client {
    fn new() -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-data")
            .join(format!("one-to-one-{}", store::random_key()));
        let cfg = Config {
            data: path.clone(),
            web: path.join("web"),
            max_size: (5 * MB) as i64,
            max_files: 5,
            quota: (5 * MB) as u64,
            ttl: 30,
            retention: 24,
            cleanup: 300,
            min_limit: 10,
            hour_limit: 60,
            p2p_chunk: 16384,
            relay_chunk: 4 * MB,
            p2p_timeout: 8000,
            stun: vec![],
            cors: vec!["http://localhost".into()],
        };
        let _ = tracing_subscriber::fmt().with_test_writer().try_init();
        let app = App::open(cfg).unwrap();
        Self {
            api: router(app.clone()),
            app,
            _tmp: Temp(path),
        }
    }
    async fn request(
        &self,
        method: &str,
        path: &str,
        data: impl Into<Body>,
        headers: &[(&str, &str)],
        status: u16,
    ) -> (HeaderMap, Bytes) {
        let mut req = Request::builder()
            .uri(path)
            .method(method)
            .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 32100))));
        for (key, val) in headers {
            req = req.header(*key, *val);
        }
        let response = self
            .api
            .clone()
            .oneshot(req.body(data.into()).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 6 * MB).await.unwrap();
        assert_eq!(
            parts.status,
            status,
            "{method} {path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(parts.headers["x-content-type-options"], "nosniff");
        (parts.headers, bytes)
    }
    async fn post(&self, path: &str, body: Value, status: u16) -> Value {
        let (_, b) = self
            .request(
                "POST",
                path,
                body.to_string(),
                &[("content-type", "application/json")],
                status,
            )
            .await;
        serde_json::from_slice(&b).unwrap()
    }
    async fn create(&self, size: usize) -> (String, String, String) {
        let p = self
            .post(
                CREATE,
                json!({"files":[{"name":"报告.txt","size":size}]}),
                200,
            )
            .await;
        assert_eq!(p["joined"], false);
        let field = |k: &str| p[k].as_str().unwrap().to_owned();
        (field("token"), field("sender_key"), field("code"))
    }
    async fn join(&self, code: &str) -> String {
        let p = self.post(JOIN, json!({"code":code}), 200).await;
        assert_eq!(p["joined"], true);
        assert!(p.get("sender_key").is_none());
        p["receiver_key"].as_str().unwrap().to_owned()
    }
    async fn upload(
        &self,
        t: &str,
        k: &str,
        offset: u64,
        bytes: impl Into<Body>,
        status: u16,
    ) -> Value {
        let path = format!("{CREATE}/{t}/chunk?idx=0&key={k}&offset={offset}");
        let (_, b) = self.request("POST", &path, bytes, &[], status).await;
        serde_json::from_slice(&b).unwrap()
    }
    async fn state(&self, t: &str, k: &str) -> Value {
        let (_, b) = self
            .request("GET", &format!("{CREATE}/{t}?key={k}"), "", &[], 200)
            .await;
        serde_json::from_slice(&b).unwrap()
    }
}

#[tokio::test]
async fn concurrent_joins_reuse_one_identity() {
    let c = Client::new();
    let (t, k, code) = c.create(1).await;
    assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()));
    let (a, b) = tokio::join!(c.join(&code), c.join(&code));
    assert_eq!(a, b);
    assert_ne!(a, k);
    assert_eq!(c.state(&t, &a).await["joined"], true);
}

#[tokio::test]
async fn unknown_codes_and_rate_limit() {
    let c = Client::new();
    c.post(JOIN, json!({"code":""}), 400).await;
    for _ in 0..10 {
        c.post(JOIN, json!({"code":"000000"}), 404).await;
    }
    c.post(JOIN, json!({"code":"000000"}), 429).await;
}

#[tokio::test]
async fn file_limits_and_validation() {
    let c = Client::new();
    for files in [
        json!([]),
        json!([{"name":" ","size":1}]),
        json!([{"name":"a","size":-1}]),
        json!(vec![json!({"name":"b","size":1}); 6]),
    ] {
        c.post(CREATE, json!({"files":files}), 400).await;
    }
    c.post(CREATE, json!({"files":[{"name":"big","size":6*MB}]}), 413)
        .await;
}

#[tokio::test]
async fn keys_are_role_scoped_and_cancel_removes_files() {
    let c = Client::new();
    let (t, k, code) = c.create(4).await;
    let r = c.join(&code).await;
    c.upload(&t, &r, 0, "abcd", 403).await;
    c.upload(&t, "", 0, "abcd", 401).await;
    c.request("GET", &format!("/d/{t}/0?key=bad"), "", &[], 403)
        .await;
    c.post(&format!("{CREATE}/{t}/verify?key={r}"), json!({}), 403)
        .await;
    c.post(&format!("{CREATE}/{t}/progress?key={k}"), json!({}), 403)
        .await;
    c.request("DELETE", &format!("{CREATE}/{t}?key={r}"), "", &[], 403)
        .await;
    let path = format!("{CREATE}/{t}?key={k}");
    c.request("DELETE", &path, "", &[], 200).await;
    c.request("GET", &path, "", &[], 404).await;
    assert_eq!(
        fs::read_dir(c.app.cfg.data.join("files")).unwrap().count(),
        0
    );
}

#[tokio::test]
async fn resume_rejects_gaps_and_truncates_old_bytes() {
    let c = Client::new();
    let (t, k, _) = c.create(8).await;
    c.upload(&t, &k, 0, "", 400).await;
    c.upload(&t, &k, 0, "abcdefgh", 200).await;
    assert_eq!(c.upload(&t, &k, 0, "wxyz", 200).await["received"], 4);
    let path = format!("/d/{t}/0?key={k}");
    c.request("GET", &path, "", &[], 409).await;
    let gap = c.upload(&t, &k, 6, "a", 409).await;
    assert!(gap["detail"].as_str().unwrap().contains("已有 4"));
    c.upload(&t, &k, 4, "12345", 400).await;
    c.upload(&t, &k, 4, "1234", 200).await;
    assert_eq!(c.request("GET", &path, "", &[], 200).await.1, "wxyz1234");
}

#[tokio::test]
async fn four_mb_chunk_and_quota_at_actual_write() {
    let c = Client::new();
    let (t, k, _) = c.create(5 * MB).await;
    let (t2, k2, _) = c.create(1).await;
    c.upload(&t, &k, 0, vec![1; 4 * MB + 1], 413).await;
    c.upload(&t, &k, 0, vec![1; 4 * MB], 200).await;
    c.upload(&t, &k, (4 * MB) as u64, vec![2; MB], 200).await;
    c.upload(&t2, &k2, 0, "z", 507).await;
    c.post(CREATE, json!({"files":[{"name":"b","size":1}]}), 507)
        .await;
    c.upload(&t, &k, 0, "a", 200).await;
    c.upload(&t2, &k2, 0, "z", 200).await;
}

#[tokio::test]
async fn range_head_and_utf8_download() {
    let c = Client::new();
    let (t, k, code) = c.create(10).await;
    let receiver = c.join(&code).await;
    let path = format!("/d/{t}/0?key={receiver}");
    c.upload(&t, &k, 0, "0123456789", 200).await;
    let (h, b) = c
        .request("GET", &path, "", &[("range", "bytes=2-5")], 206)
        .await;
    assert_eq!(b, "2345");
    assert_eq!(h["content-range"], "bytes 2-5/10");
    assert!(
        h["content-disposition"]
            .to_str()
            .unwrap()
            .contains("filename*=UTF-8''%E6")
    );
    assert_eq!(
        c.request("GET", &path, "", &[("range", "bytes=-3")], 206)
            .await
            .1,
        "789"
    );
    c.request("GET", &path, "", &[("range", "bytes=10-")], 416)
        .await;
    let (h, b) = c.request("HEAD", &path, "", &[], 200).await;
    assert_eq!(h["accept-ranges"], "bytes");
    assert_eq!(h["content-length"], "10");
    assert!(b.is_empty());
    c.request("HEAD", &format!("/d/{t}/1?key={k}"), "", &[], 404)
        .await;
}

#[tokio::test]
async fn zero_byte_and_untrusted_filenames() {
    let c = Client::new();
    let p = c
        .post(
            CREATE,
            json!({"files":[{"name":"../../etc/passwd","size":0}]}),
            200,
        )
        .await;
    let t = p["token"].as_str().unwrap();
    let key = p["sender_key"].as_str().unwrap();
    let dir = fs::read_dir(c.app.cfg.data.join("files"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(dir.join("0.part").is_file());
    assert!(
        c.request("GET", &format!("/d/{t}/0?key={key}"), "", &[], 200)
            .await
            .1
            .is_empty()
    );
}

#[tokio::test]
async fn relay_hash_submission_and_progress() {
    let c = Client::new();
    let (t, k, code) = c.create(10).await;
    let r = c.join(&code).await;
    let path = format!("{CREATE}/{t}");
    let sha = "ab".repeat(32);
    let v = c
        .post(
            &format!("{path}/verify?key={k}"),
            json!({"files":[{"idx":0,"sha256":sha}]}),
            200,
        )
        .await;
    assert_eq!(v["files"][0]["sha256"], sha);
    let relay = c
        .post(
            &format!("{path}/switch-relay?key={k}"),
            json!({"reason":"timeout"}),
            200,
        )
        .await;
    assert_eq!(relay["reason"], "timeout");
    c.post(
        &format!("{path}/progress?key={r}"),
        json!({"files":[{"idx":0,"received":2,"sha256":sha}]}),
        200,
    )
    .await;
    let p = c.state(&t, &k).await;
    assert_eq!(p["transport"], "relay");
    assert_eq!(p["files"][0]["received"], 2);
    assert_eq!(p["files"][0]["sha256"], sha);
}

#[tokio::test]
async fn expired_data_is_denied_and_cleaned() {
    let c = Client::new();
    let (t, k, code) = c.create(1).await;
    c.app
        .run(|s, _| {
            s.db.execute("UPDATE transfer SET expires_at=0", [])?;
            Ok(())
        })
        .await
        .unwrap();
    let path = format!("/d/{t}/0?key={k}");
    c.request("GET", &path, "", &[], 410).await;
    c.post(JOIN, json!({"code":code}), 404).await;
    c.app.cleanup().await.unwrap();
    c.request("GET", &path, "", &[], 404).await;
    assert_eq!(
        fs::read_dir(c.app.cfg.data.join("files")).unwrap().count(),
        0
    );
}

#[tokio::test]
async fn mobile_cors_and_config() {
    let c = Client::new();
    let (h, b) = c
        .request(
            "GET",
            "/api/config",
            "",
            &[("origin", "http://localhost")],
            200,
        )
        .await;
    assert_eq!(h["access-control-allow-origin"], "http://localhost");
    assert_eq!(h["x-frame-options"], "DENY");
    assert_eq!(h["referrer-policy"], "no-referrer");
    assert_eq!(
        serde_json::from_slice::<Value>(&b).unwrap()["relay_chunk_size"],
        4 * MB
    );
}
type Socket = WebSocketStream<TcpStream>;
async fn open(
    addr: SocketAddr,
    path: String,
) -> Result<Socket, tokio_tungstenite::tungstenite::Error> {
    let stream = TcpStream::connect(addr).await.unwrap();
    client_async(format!("ws://{addr}{path}"), stream)
        .await
        .map(|p| p.0)
}
async fn send(ws: &mut Socket, v: Value) {
    ws.send(Message::text(v.to_string())).await.unwrap();
}
async fn receive(ws: &mut Socket) -> Value {
    let msg = timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}

#[tokio::test]
async fn websocket_auth_signaling_replacement_and_disconnect() {
    let c = Client::new();
    let (t, k, code) = c.create(1).await;
    let r = c.join(&code).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let api = c.api.clone();
    let task = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let rejected = open(addr, format!("/ws/{t}?role=sender&key={r}"))
        .await
        .unwrap_err();
    assert!(
        matches!(rejected,tokio_tungstenite::tungstenite::Error::Http(res) if res.status()==StatusCode::FORBIDDEN)
    );
    let mut sender = open(addr, format!("/ws/{t}?role=sender&key={k}"))
        .await
        .unwrap();
    send(&mut sender, json!({"type":"signal"})).await;
    assert_eq!(receive(&mut sender).await["type"], "peer-absent");
    let path = format!("/ws/{t}?role=receiver&key={r}");
    let mut old = open(addr, path.clone()).await.unwrap();
    assert_eq!(receive(&mut sender).await["type"], "peer-present");
    assert_eq!(receive(&mut old).await["type"], "peer-present");
    send(&mut sender, json!({"type":"signal","data":{"sdp":"offer"}})).await;
    assert_eq!(
        receive(&mut old).await,
        json!({"type":"signal","data":{"sdp":"offer"},"from":"sender"})
    );
    send(&mut sender, json!({"type":"ping"})).await;
    assert_eq!(receive(&mut sender).await["type"], "pong");
    let mut new = open(addr, path).await.unwrap();
    assert_eq!(receive(&mut old).await["type"], "replaced");
    let close = timeout(Duration::from_secs(3), old.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(close,Message::Close(Some(frame)) if u16::from(frame.code)==4409));
    assert_eq!(receive(&mut sender).await["type"], "peer-present");
    assert_eq!(receive(&mut new).await["type"], "peer-present");
    send(&mut new, json!({"type":"p2p-failed"})).await;
    assert_eq!(
        receive(&mut sender).await,
        json!({"type":"p2p-failed","from":"receiver"})
    );
    assert_eq!(c.state(&t, &k).await["transport"], "relay");
    new.close(None).await.unwrap();
    assert_eq!(
        receive(&mut sender).await,
        json!({"type":"peer-left","role":"receiver"})
    );
    c.request("DELETE", &format!("{CREATE}/{t}?key={k}"), "", &[], 200)
        .await;
    let closed = timeout(Duration::from_secs(3), sender.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(closed, Message::Close(Some(frame)) if u16::from(frame.code) == 4404));
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn restart_recovers_partial_upload_and_receiver_key() {
    let c = Client::new();
    let (t, k, code) = c.create(11).await;
    let receiver = c.join(&code).await;
    c.upload(&t, &k, 0, "hello", 200).await;
    let cfg = (*c.app.cfg).clone();
    let Client { app, api, _tmp } = c;
    drop((api, app));
    fs::create_dir(&cfg.web).unwrap();
    fs::write(cfg.web.join("index.html"), "frontend").unwrap();
    let app = App::open(cfg).unwrap();
    let c = Client {
        api: router(app.clone()),
        app,
        _tmp,
    };
    assert_eq!(c.request("GET", "/", "", &[], 200).await.1, "frontend");
    assert_eq!(c.join(&code).await, receiver);
    assert_eq!(c.state(&t, &k).await["files"][0]["received"], 5);
    c.upload(&t, &k, 5, " world", 200).await;
    let path = format!("/d/{t}/0?key={receiver}");
    assert_eq!(c.request("GET", &path, "", &[], 200).await.1, "hello world");
}
