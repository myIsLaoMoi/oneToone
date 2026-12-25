use std::{
    fs,
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use transfer_core::{Source, Transfer};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// Use the actual repository server with an isolated database and no external STUN.
fn roundtrip(relay: bool) {
    let root = tempfile::tempdir_in("target").unwrap();
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let _server = Server(
        Command::new(
            std::env::var_os("TRANSFER_SERVER")
                .expect("set TRANSFER_SERVER to the compiled Rust server"),
        )
        .env("HOST", "127.0.0.1")
        .env("PORT", addr.port().to_string())
        .env("STUN_URLS", "")
        .env("DATA_DIR", root.path().join("data"))
        .env("RELAY_CHUNK_SIZE", "65536")
        .spawn()
        .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(45);
    while TcpStream::connect(addr).is_err() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(50));
    }
    let send = tempfile::tempdir_in("target").unwrap();
    let recv = tempfile::tempdir_in("target").unwrap();
    let bytes = (0..1_250_003).map(|n| (n % 251) as u8).collect::<Vec<_>>();
    fs::write(send.path().join("0.part"), &bytes).unwrap();
    fs::write(send.path().join("1.part"), []).unwrap();
    let sender = Transfer::new();
    let receiver = Transfer::new();
    let sources = ["照片.bin", "empty.txt"]
        .into_iter()
        .map(|name| Source {
            name: name.into(),
            mime: "application/octet-stream".into(),
        })
        .collect();
    let base = format!("http://{addr}");
    thread::scope(|scope| {
        scope.spawn(|| {
            sender.run(
                base.clone(),
                send.path().display().to_string(),
                sources,
                String::new(),
                relay,
            )
        });
        while sender.snapshot().code.is_empty()
            && !sender.snapshot().failed
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(20));
        }
        scope.spawn(|| {
            receiver.run(
                base.clone(),
                recv.path().display().to_string(),
                vec![],
                sender.snapshot().code,
                false,
            )
        });
        while Instant::now() < deadline {
            let (s, r) = (sender.snapshot(), receiver.snapshot());
            if s.failed || r.failed || (s.complete && r.complete) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        if !receiver.snapshot().complete || !sender.snapshot().complete {
            eprintln!(
                "sender={} receiver={}",
                sender.snapshot().message,
                receiver.snapshot().message
            );
            sender.cancel();
            receiver.cancel();
        }
    });
    assert!(sender.snapshot().complete, "{}", sender.snapshot().message);
    assert!(
        receiver.snapshot().complete,
        "{}",
        receiver.snapshot().message
    );
    assert_eq!(sender.snapshot().message.contains("直连"), !relay);
    assert_eq!(receiver.snapshot().names[0], "照片.bin");
    assert!(fs::read(recv.path().join("0.part")).unwrap() == bytes);
    assert_eq!(fs::metadata(recv.path().join("1.part")).unwrap().len(), 0);
}

#[test]
#[ignore = "requires TRANSFER_SERVER"]
fn direct_with_empty_file() {
    roundtrip(false)
}

#[test]
#[ignore = "requires TRANSFER_SERVER"]
fn multichunk_relay() {
    roundtrip(true)
}
