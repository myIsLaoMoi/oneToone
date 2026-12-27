use super::*;
use std::{
    fs,
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

#[test]
fn incoming_names_are_one_safe_component() {
    for name in [
        "../x",
        r"D:\a",
        "a:b",
        "CON.txt",
        "LPT1 .log",
        "..",
        "COM²",
        "a\u{202e}b",
    ] {
        let safe = safe_name(name);
        assert_ne!(safe, name);
        assert_eq!(Path::new(&safe).components().count(), 1);
        assert!(!safe.contains(['/', '\\', ':']));
    }
    assert_eq!(safe_name("合影 1.jpg"), "合影 1.jpg");
    assert!(safe_name(&"🦀".repeat(255)).encode_utf16().count() < 240);
    #[cfg(not(windows))]
    assert!(safe_name(&"文".repeat(150)).len() <= 230);
}

#[test]
fn never_overwrites() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let part = dir.path().join("0.part");
    fs::write(&part, b"new").unwrap();
    fs::write(dir.path().join("notes.txt"), b"old").unwrap();
    assert_eq!(
        publish(&part, dir.path(), "notes.txt").unwrap(),
        "notes (1).txt"
    );
    assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"old");
    assert_eq!(fs::read(dir.path().join("notes (1).txt")).unwrap(), b"new");
}

#[cfg(windows)]
#[test]
#[ignore = "interactive Windows folder picker, set PICKER_TEST_DIR to a test directory"]
fn windows_picker_export() {
    let Some(expected) = std::env::var_os("PICKER_TEST_DIR") else { return };
    let _apartment = folders::Apartment::init().unwrap();
    let (folder, grant) = folders::pick_console().unwrap().expect("cancelled");
    eprintln!("picked");
    assert_eq!(folder, PathBuf::from(expected));
    let root = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let dest = try_prepare_folder(&folder, &root.path().join("data"), Some(&grant)).unwrap();
    eprintln!("prepared");
    let part = dest.stage.path().join("0.part");
    let payload = vec![42u8; 1024 * 1024 + 1];
    fs::write(&part, &payload).unwrap();
    let name = format!("快传测试-{}.tmp", std::process::id());
    let actual = dest.save(&part, &name).unwrap();
    eprintln!("saved {actual}");
    let path = folder.join(&actual);
    let bytes = fs::read(&path);
    let file = grant.resolve().unwrap().GetFileAsync(&actual.as_str().into()).unwrap().join().unwrap();
    file.DeleteAsync(windows::Storage::StorageDeleteOption::PermanentDelete).unwrap().join().unwrap();
    assert_eq!(bytes.unwrap(), payload);
}

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn roundtrip(relay: bool) {
    let root = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let _server = Server(
        Command::new(std::env::var_os("TRANSFER_SERVER").unwrap())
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
    let base = format!("http://{addr}");
    let first = root.path().join("照片.bin");
    let second = root.path().join("empty.txt");
    let bytes = (0..1_250_003).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    fs::write(&first, &bytes).unwrap();
    fs::write(&second, []).unwrap();
    let items = inspect(vec![first, second]).unwrap();
    let (send, recv) = (Job::new(), Job::new());
    thread::scope(|scope| {
        scope.spawn(|| send.run(base.clone(), Request::Send { items, relay }));
        while send.busy() && send.progress().code.is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
        scope.spawn(|| {
            recv.run(
                base.clone(),
                Request::Receive {
                    code: send.progress().code,
                    stage: prepare_folder(root.path(), root.path(), None).unwrap(),
                },
            )
        });
        while (send.busy() || recv.busy()) && Instant::now() < deadline {
            if send.progress().failed || recv.progress().failed {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        send.cancel();
        recv.cancel();
    });
    for job in [send, recv] {
        let p = job.progress();
        assert!(p.done && !p.failed, "{}", p.message);
        assert_eq!(p.relayed, relay);
    }
    assert!(fs::read(root.path().join("照片 (1).bin")).unwrap() == bytes);
    assert_eq!(
        fs::metadata(root.path().join("empty (1).txt"))
            .unwrap()
            .len(),
        0
    );
}

#[test]
#[ignore = "requires TRANSFER_SERVER"]
fn direct() {
    roundtrip(false)
}

#[test]
#[ignore = "requires TRANSFER_SERVER"]
fn relay() {
    roundtrip(true)
}

#[test]
fn cancellation_cleans_parts() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let job = Job::new();
    job.cancel();
    job.run(
        "http://127.0.0.1".into(),
        Request::Receive {
            code: "123456".into(),
            stage: prepare_folder(dir.path(), dir.path(), None).unwrap(),
        },
    );
    assert!(job.progress().failed);
    assert_eq!(job.progress().message, "已停止传输");
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}
