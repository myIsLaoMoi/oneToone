use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};
use transfer_core::{Source, Transfer};

const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

// Close each connection so the test can cut a response in the middle of a block.
fn accept(listener: &TcpListener, path: &str) -> (TcpStream, String, Vec<u8>) {
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line);
    }
    assert!(headers.starts_with(path), "{headers}");
    let size = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap_or("0")
        .parse()
        .unwrap();
    let mut body = vec![0; size];
    reader.read_exact(&mut body).unwrap();
    (stream, headers, body)
}

fn reply(listener: &TcpListener, path: &str, body: &str) {
    let (mut stream, _, _) = accept(listener, path);
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn info() -> String {
    json!({"code":"012345","token":"test","sender_key":"send","receiver_key":"recv",
        "transport":"relay","stun":[],"p2p_chunk_size":16384,"relay_chunk_size":2,
        "p2p_timeout_ms":1000,"files":[{"name":"a","size":3,"mime":"","idx":0,
        "sha256":HASH,"status":"uploaded"}]})
    .to_string()
}

fn run(sending: bool, serve: impl FnOnce(TcpListener) + Send) -> std::sync::Arc<Transfer> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let dir = tempfile::tempdir_in("target").unwrap();
    let transfer = Transfer::new();
    let sources = if sending {
        fs::write(dir.path().join("0.part"), b"abc").unwrap();
        vec![Source {
            name: "a".into(),
            mime: "".into(),
        }]
    } else {
        vec![]
    };
    thread::scope(|scope| {
        scope.spawn(move || serve(listener));
        transfer.run(
            base,
            dir.path().display().to_string(),
            sources,
            "012345".into(),
            true,
        );
    });
    if !sending && transfer.snapshot().complete {
        assert_eq!(fs::read(dir.path().join("0.part")).unwrap(), b"abc");
    }
    transfer
}

fn join(listener: &TcpListener) {
    reply(listener, "POST /api/transfers/join ", &info());
    reply(
        listener,
        "POST /api/transfers/test/switch-relay?key=recv ",
        "{}",
    );
    reply(listener, "GET /api/transfers/test?key=recv ", &info());
}

#[test]
fn truncated_response_resumes_from_bytes_written() {
    let t = run(false, |l| {
        join(&l);
        for (offset, content) in [(0, "ab"), (2, "c")] {
            let (mut s, headers, _) = accept(&l, "GET /d/test/0?key=recv ");
            assert!(headers.contains(&format!("range: bytes={offset}-")));
            write!(s,"HTTP/1.1 206 Partial Content\r\nConnection: close\r\nContent-Length: {}\r\nContent-Range: bytes {offset}-2/3\r\n\r\n{content}",3-offset).unwrap();
        }
    });
    assert!(t.snapshot().complete, "{}", t.snapshot().message);
}

#[test]
fn bad_digest_prevents_export() {
    let t = run(false, |l| {
        join(&l);
        reply(&l, "GET /d/test/0?key=recv ", "abd");
    });
    assert!(t.snapshot().failed && !t.snapshot().complete);
    assert!(t.snapshot().message.contains("校验失败"));
}

#[test]
fn lost_upload_ack_resumes_from_server_head() {
    let t = run(true, |l| {
        reply(&l, "POST /api/transfers ", &info());
        reply(&l, "POST /api/transfers/test/verify?key=send ", "{}");
        reply(&l, "POST /api/transfers/test/switch-relay?key=send ", "{}");
        for (offset, expected) in [(0, "ab"), (2, "c")] {
            let (mut head, _, _) = accept(&l, "HEAD /d/test/0?key=send ");
            write!(
                head,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {offset}\r\n\r\n"
            )
            .unwrap();
            drop(head);
            let (mut s, _, body) = accept(
                &l,
                &format!("POST /api/transfers/test/chunk?key=send&idx=0&offset={offset} "),
            );
            assert_eq!(body, expected.as_bytes());
            if offset == 2 {
                write!(s,"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 14\r\n\r\n{{\"received\":3}}").unwrap();
            }
        }
    });
    assert!(t.snapshot().complete, "{}", t.snapshot().message);
}

#[test]
fn cancelled_job_does_not_contact_server() {
    let t = Transfer::new();
    t.cancel();
    t.run(
        "http://127.0.0.1".into(),
        String::new(),
        vec![],
        "000000".into(),
        false,
    );
    assert_eq!(t.snapshot().message, "已停止传输");
}
