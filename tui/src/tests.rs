use crate::{
    app::{App, Overlay, Page},
    config::{Args, Settings, ticket},
    ui,
};
use clap::Parser;
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};
use std::{
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn new(dir: &Path, args: &[&str]) -> App {
    let args = Args::parse_from(std::iter::once("tui").chain(args.iter().copied()));
    App::new(args, dir.join("settings.json")).unwrap()
}
fn press(app: &mut App, key: K) {
    app.handle(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)));
}
fn screen(app: &App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ui::draw(f, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn quick_receive_respects_files_and_needs_confirmation() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut app = new(dir.path(), &[]);
    for c in "001234".chars() {
        press(&mut app, K::Char(c));
    }
    assert!(app.page == Page::Receive && app.task.is_none());
    assert_eq!(app.code, "001234");
    press(&mut app, K::Esc);
    assert!(app.page == Page::Send);
    let file = dir.path().join("001234");
    fs::write(&file, "sample").unwrap();
    app.handle(Event::Paste(file.display().to_string()));
    app.handle(Event::Paste(
        "https://example.org/#/receive?c=987654".into(),
    ));
    assert_eq!(app.code, "987654");
    assert!(app.page == Page::Receive && app.task.is_none());
    press(&mut app, K::Esc);
    assert_eq!(app.items[0].path, file);
    for value in ["001234", "https://example.org/#/receive?c=001234"] {
        let app = new(dir.path(), &[value]);
        assert!(app.page == Page::Receive && app.code == "001234" && app.task.is_none());
    }
}

#[test]
fn search_keeps_multiple_selections_and_resets_cleanly() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let first = dir.path().join("a.bin");
    let second = dir.path().join("笔记.TXT");
    fs::write(&first, "").unwrap();
    fs::write(&second, "").unwrap();
    let mut app = new(dir.path(), &[first.to_str().unwrap()]);
    press(&mut app, K::Char('b'));
    for c in "txt".chars() {
        press(&mut app, K::Char(c));
    }
    assert!(!screen(&app, 52, 18).contains("a.bin"));
    press(&mut app, K::Char(' '));
    assert_eq!(app.items[1].path, second);
    press(&mut app, K::Char('z'));
    press(&mut app, K::Enter);
    assert!(matches!(&app.overlay,Some(Overlay::Browse(b)) if b.visible.is_empty()));
    press(&mut app, K::Esc);
    assert!(screen(&app, 52, 18).contains("a.bin"));
    press(&mut app, K::Tab);
    assert!(app.overlay.is_none() && app.items.len() == 2);
}

#[test]
fn editing_replaces_defaults_without_a_clear_step() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut app = new(dir.path(), &[]);
    press(&mut app, K::Char('S'));
    app.handle(Event::Paste("https://example.org".into()));
    press(&mut app, K::Enter);
    assert_eq!(app.settings.base, "https://example.org");
    press(&mut app, K::Char('s'));
    press(&mut app, K::End);
    press(&mut app, K::Char('/'));
    press(&mut app, K::Char('x'));
    press(&mut app, K::Enter);
    assert_eq!(app.settings.base, "https://example.org/x");
}

#[test]
fn code_and_url_never_change_server() {
    assert_eq!(ticket(" 001-234 ").unwrap(), "001234");
    for bad in [
        "9999999",
        "１２３４５６",
        "abc123456",
        "https://127.0.0.1:123456/",
        "?c=1234567",
    ] {
        assert!(ticket(bad).is_err());
    }
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut app = new(dir.path(), &["--receive", "123456"]);
    let base = app.settings.base.clone();
    app.handle(Event::Paste(
        "https://example.org/#/receive?other=12&c=001234".into(),
    ));
    assert_eq!(app.code, "001234");
    assert_eq!(app.settings.base, base);
    for c in "https://test.invalid/#/receive?c=001234".chars() {
        press(&mut app, K::Char(c));
    }
    press(&mut app, K::Enter);
    assert!(app.overlay.is_none() && !app.refreshing());
    assert_eq!(app.settings.base, base);
    app.handle(Event::Paste("broken".into()));
    assert_eq!(app.code, "001234");
    assert!(!app.notice.is_empty());
    assert!(Args::try_parse_from(["tui", "--receive", "000000", "file"]).is_err());
}

#[test]
fn browse_and_edit_preserve_selection() {
    let root = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let a = root.path().join("a b.txt");
    let b = root.path().join("中文.txt");
    fs::write(&a, "ok").unwrap();
    fs::write(&b, "").unwrap();
    let mut app = new(root.path(), &[a.to_str().unwrap()]);
    press(&mut app, K::Char('b'));
    press(&mut app, K::End);
    press(&mut app, K::Char(' '));
    press(&mut app, K::Esc);
    assert_eq!(app.items.len(), 2);
    assert_eq!(app.items[1].path, b);
    press(&mut app, K::Delete);
    press(&mut app, K::Char('a'));
    app.handle(Event::Paste(format!("\"{}\"", a.display())));
    press(&mut app, K::Enter);
    assert_eq!(app.items.len(), 1);
    press(&mut app, K::Char('a'));
    app.handle(Event::Paste(format!("{}字", b.display())));
    press(&mut app, K::Backspace);
    press(&mut app, K::Enter);
    assert_eq!(app.items.len(), 2);
    press(&mut app, K::Char('m'));
    assert!(app.relay);
    press(&mut app, K::Char('x'));
    assert!(app.items.is_empty());
}

#[test]
fn settings_commit_only_valid_explicit_changes() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut app = new(
        dir.path(),
        &["--server", "https://example.org", "--receive", "007123"],
    );
    press(&mut app, K::Char('b'));
    press(&mut app, K::Esc);
    press(&mut app, K::Char('d'));
    app.handle(Event::Key(KeyEvent::new(
        K::Char('u'),
        KeyModifiers::CONTROL,
    )));
    app.handle(Event::Paste(
        dir.path().join("missing").display().to_string(),
    ));
    press(&mut app, K::Enter);
    assert!(app.overlay.is_some() && !app.config.exists());
    app.handle(Event::Key(KeyEvent::new(
        K::Char('u'),
        KeyModifiers::CONTROL,
    )));
    app.handle(Event::Paste(dir.path().display().to_string()));
    press(&mut app, K::Enter);
    assert!(app.overlay.is_none());
    let stored = Settings::load(&app.config).unwrap();
    assert_eq!(stored.folder, dir.path());
    assert_ne!(stored.base, app.settings.base);
    assert_eq!(app.code, "007123");
    press(&mut app, K::Char('s'));
    press(&mut app, K::Enter);
    assert_eq!(new(dir.path(), &[]).settings.base, app.settings.base);
}

#[test]
fn all_pages_resize_and_accept_wide_text() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut app = new(dir.path(), &[]);
    for i in 1..=4 {
        press(&mut app, K::F(i));
        for (w, h) in [(10, 3), (52, 18), (80, 24), (150, 40)] {
            assert!(screen(&app, w, h).contains(if w < 52 { "请" } else { "F1" }));
        }
    }
    press(&mut app, K::Char('s'));
    app.handle(Event::Paste("汉字".repeat(100)));
    assert!(screen(&app, 52, 18).contains("Ctrl+U"));
}

fn wait(app: &mut App, ready: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(35);
    loop {
        app.tick();
        if ready(app) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{} {:?}",
            app.notice,
            app.task.as_ref().map(|t| &t.progress.message)
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "requires TRANSFER_SERVER"]
fn tui_roundtrip_and_cancel() {
    use std::{
        net::{TcpListener, TcpStream},
        process::{Child, Command},
    };
    struct Server(Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let _server = Server(
        Command::new(std::env::var_os("TRANSFER_SERVER").unwrap())
            .env("HOST", "127.0.0.1")
            .env("PORT", addr.port().to_string())
            .env("DATA_DIR", dir.path().join("data"))
            .env("STUN_URLS", "")
            .spawn()
            .unwrap(),
    );
    let base = format!("http://{addr}");
    let file = dir.path().join("测试.bin");
    let bytes = vec![37; 350_001];
    fs::write(&file, &bytes).unwrap();
    let mut send = new(dir.path(), &["--server", &base, file.to_str().unwrap()]);
    let out = dir.path().to_str().unwrap();
    let mut recv = new(dir.path(), &["--server", &base, "--output", out]);
    wait(&mut send, |_| TcpStream::connect(addr).is_ok());
    press(&mut send, K::Char('t'));
    wait(&mut send, |app| !app.refreshing());
    assert!(send.notice.contains("已连接"), "{}", send.notice);
    press(&mut send, K::Enter);
    press(&mut send, K::Char('q'));
    assert!(matches!(
        send.overlay,
        Some(Overlay::Confirm { exit: true })
    ));
    press(&mut send, K::Esc);
    press(&mut send, K::Esc);
    press(&mut send, K::Char('y'));
    wait(&mut send, |app| !app.refreshing());
    assert!(send.history[0].progress.failed && !send.exit);
    press(&mut send, K::Enter);
    assert_eq!(send.items.len(), 1);
    for relay in [false, true] {
        if relay {
            send.handle(Event::Paste(file.display().to_string()));
            press(&mut send, K::Char('m'));
        }
        press(&mut send, K::Enter);
        wait(&mut send, |a| {
            !a.refreshing() || (!relay && a.share().is_some())
        });
        let url = send.share().unwrap();
        assert!(screen(&send, 80, 24).contains(&url));
        press(&mut recv, K::Esc);
        if relay {
            recv.handle(Event::Paste(url));
        } else {
            for c in ticket(&url).unwrap().chars() {
                press(&mut recv, K::Char(c));
            }
        }
        assert!(recv.page == Page::Receive && recv.task.is_none());
        press(&mut recv, K::Enter);
        for app in [&mut send, &mut recv] {
            wait(app, |a| !a.refreshing());
            let p = &app.task.as_ref().unwrap().progress;
            assert!(!p.failed, "{}", p.message);
            assert_eq!(p.relayed, relay);
            assert!(screen(app, 80, 24).contains("100%"));
            press(app, K::Enter);
        }
        assert!(send.items.is_empty() && recv.code.is_empty());
        assert_eq!(
            fs::read(dir.path().join(if relay {
                "测试 (2).bin"
            } else {
                "测试 (1).bin"
            }))
            .unwrap(),
            bytes
        );
    }
    assert_eq!(send.history.len(), 3);
    assert!(send.history[0].share.as_ref().unwrap().starts_with(&base));
    assert!(send.history[1].share.is_none());
    press(&mut send, K::F(3));
    assert!(send.page == Page::History);
    press(&mut send, K::Char('x'));
    assert!(send.history.is_empty());
}
