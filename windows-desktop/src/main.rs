#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod folders;
mod transfer;

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{
    AppHandle, DragDropEvent, Emitter, Manager, State, WebviewEvent, WebviewWindow, WindowEvent,
};
use transfer::{Item, Job, Progress, Request, inspect, prepare_folder};

#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    base: String,
    folder: PathBuf,
    #[serde(default, skip_deserializing)]
    fallback: bool,
    #[serde(skip)]
    grant: Option<folders::Grant>,
}

fn resolve_folder(mut settings: Settings, system: Option<&Path>, data: &Path) -> Settings {
    // Older versions saved the system folder when the user set only a server.
    // Leave explicitly chosen non-default locations alone.
    let fallback = data.join("Downloads");
    if system == Some(settings.folder.as_path())
        && prepare_folder(&settings.folder, data, None).is_err()
        && fs::create_dir_all(&fallback).is_ok()
        && prepare_folder(&fallback, data, None).is_ok()
    {
        settings.folder.clone_from(&fallback);
    }
    if settings.folder == fallback {
        let _ = fs::create_dir_all(&fallback);
    }
    settings.fallback = settings.folder == fallback;
    settings
}

struct Desktop {
    config: PathBuf,
    settings: Mutex<Settings>,
    selected: Mutex<HashMap<PathBuf, Item>>,
    job: Mutex<Option<Arc<Job>>>,
}

impl Desktop {
    fn update(&self, change: impl FnOnce(&mut Settings)) -> Result<Settings, String> {
        let mut settings = self.settings.lock().unwrap();
        let mut next = settings.clone();
        change(&mut next);
        let dir = self.config.parent().unwrap();
        let save = || -> std::io::Result<()> {
            fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(&mut tmp, &next)?;
            tmp.persist(&self.config)?;
            Ok(())
        };
        save().map_err(|_| "无法保存设置，请检查目录写入权限")?;
        *settings = next.clone();
        Ok(next)
    }

    fn remember(&self, items: &[Item]) {
        let mut selected = self.selected.lock().unwrap();
        for item in items {
            selected.insert(item.path.clone(), item.clone());
        }
    }
}

fn normalize(value: &str) -> Result<String, String> {
    let value = value.trim();
    let error = "请输入完整地址，例如 https://example.com";
    let url = reqwest::Url::parse(value).map_err(|_| error)?;
    if !matches!(url.scheme(), "https" | "http")
        || !value.contains("://")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(error.into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

#[tauri::command]
fn settings(state: State<Desktop>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn set_server(state: State<Desktop>, value: String) -> Result<Settings, String> {
    let base = normalize(&value)?;
    state.update(|s| s.base = base)
}

#[tauri::command]
async fn test_server(value: String) -> Result<(), String> {
    let base = normalize(&value)?;
    let error = "连接失败，请检查服务器地址和网络";
    let mut response = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| error)?
        .get(format!("{base}/api/config"))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| error)?;
    let mut data = Vec::new();
    while let Some(buf) = response.chunk().await.map_err(|_| error)? {
        if data.len() + buf.len() > 65536 {
            return Err("服务器响应异常".into());
        }
        data.extend_from_slice(&buf);
    }
    let error = "未识别到文件快传服务，请检查地址";
    let config: serde_json::Value = serde_json::from_slice(&data).map_err(|_| error)?;
    if !config["max_files"].is_number() || !config["max_file_size"].is_number() {
        return Err(error.into());
    }
    Ok(())
}

#[tauri::command]
async fn choose_files(
    window: WebviewWindow,
    state: State<'_, Desktop>,
) -> Result<Vec<Item>, String> {
    let paths = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .set_title("选择要发送的文件")
        .pick_files()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.path().to_owned())
        .collect();
    let items = tauri::async_runtime::spawn_blocking(move || inspect(paths))
        .await
        .map_err(|_| "无法读取文件")??;
    state.remember(&items);
    Ok(items)
}

#[tauri::command]
async fn choose_folder(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    typed: Option<PathBuf>,
) -> Result<Option<Settings>, String> {
    let current = settings(state.clone());
    let choice = if let Some(path) = typed {
        if !path.is_absolute() || !path.is_dir() {
            return Err(format!(
                "请选择已有文件夹，当前路径为「{}」",
                path.display()
            ));
        }
        let grant = if path == current.folder {
            current.grant
        } else {
            None
        };
        (path, grant)
    } else {
        let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
        match tauri::async_runtime::spawn_blocking(move || folders::pick(hwnd))
            .await
            .map_err(|e| e.to_string())?
        {
            Ok(Some((path, grant))) => (path, Some(grant)),
            Ok(None) => return Ok(None),
            Err(_) => {
                let Some(dir) = rfd::AsyncFileDialog::new()
                    .set_parent(&window)
                    .set_directory(&current.folder)
                    .set_title("选择接收文件夹")
                    .pick_folder()
                    .await
                else {
                    return Ok(None);
                };
                (dir.path().to_owned(), None)
            }
        }
    };
    let data = state.config.parent().unwrap().to_owned();
    let (path, grant) = choice;
    let next = tauri::async_runtime::spawn_blocking(move || {
        let dest = prepare_folder(&path, &data, grant.as_ref())?;
        let grant = grant.or(dest.grant);
        if let Some(access) = &grant {
            let _ = folders::remember(access);
        }
        Ok::<_, String>((path, grant))
    })
    .await
    .map_err(|_| "无法检查保存目录")??;
    state
        .update(|s| {
            (s.folder, s.grant) = next;
            s.fallback = false;
        })
        .map(Some)
}

#[tauri::command]
async fn open_folder(state: State<'_, Desktop>) -> Result<(), String> {
    let prefs = settings(state);
    tauri::async_runtime::spawn_blocking(move || folders::open(&prefs.folder, prefs.grant.as_ref()))
        .await
        .map_err(|_| "无法启动资源管理器")?
}

#[tauri::command]
async fn start(
    state: State<'_, Desktop>,
    paths: Vec<PathBuf>,
    code: Option<String>,
    relay: bool,
) -> Result<(), String> {
    let Settings {
        base,
        folder,
        grant,
        ..
    } = settings(state.clone());
    let base = normalize(&base)?;
    let request = if let Some(code) = code {
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err("请输入六位数字取件码".into());
        }
        let data = state.config.parent().unwrap().to_owned();
        let stage = tauri::async_runtime::spawn_blocking(move || {
            prepare_folder(&folder, &data, grant.as_ref())
        })
        .await
        .map_err(|_| "无法检查保存目录")??;
        Request::Receive { code, stage }
    } else {
        if paths.is_empty() {
            return Err("请先添加文件".into());
        }
        let selected = state.selected.lock().unwrap();
        let items = paths
            .iter()
            .map(|p| selected.get(p).cloned().ok_or("请重新选择文件"))
            .collect::<Result<Vec<_>, _>>()?;
        Request::Send { items, relay }
    };
    let mut current = state.job.lock().unwrap();
    if current.as_ref().is_some_and(|job| job.busy()) {
        return Err("已有传输正在进行".into());
    }
    let job = Arc::new(Job::new());
    *current = Some(job.clone());
    tauri::async_runtime::spawn_blocking(move || job.run(base, request));
    Ok(())
}

#[tauri::command]
fn status(state: State<Desktop>) -> Option<Progress> {
    state.job.lock().unwrap().as_ref().map(|job| job.progress())
}

#[tauri::command]
fn cancel(state: State<Desktop>) {
    if let Some(job) = state.job.lock().unwrap().as_ref() {
        job.cancel();
    }
}

fn dropped(app: &AppHandle, event: &DragDropEvent) {
    match event {
        DragDropEvent::Enter { .. } => {
            let _ = app.emit("hover-files", true);
        }
        DragDropEvent::Leave => {
            let _ = app.emit("hover-files", false);
        }
        DragDropEvent::Drop { paths, .. } => {
            let _ = app.emit("hover-files", false);
            let paths = paths.clone();
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || match inspect(paths) {
                Ok(items) => {
                    app.state::<Desktop>().remember(&items);
                    let _ = app.emit("added-files", items);
                }
                Err(error) => {
                    let _ = app.emit("file-error", error);
                }
            });
        }
        _ => {}
    }
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            // Restricted Windows profiles may not have writable LocalAppData.
            let profile = app.path().app_local_data_dir()?;
            let data = if fs::create_dir_all(&profile).is_ok()
                && tempfile::tempfile_in(&profile).is_ok()
            {
                profile
            } else {
                let portable = std::env::current_exe()?.with_file_name("one-to-one-data");
                fs::create_dir_all(&portable)?;
                portable
            };
            let config = data.join("settings.json");
            let system = app.path().download_dir().ok();
            let settings = fs::read(&config)
                .ok()
                .and_then(|data| serde_json::from_slice(&data).ok())
                .unwrap_or(Settings {
                    base: String::new(),
                    folder: system.clone().unwrap_or_else(|| data.join("Downloads")),
                    fallback: false,
                    grant: None,
                });
            let settings = resolve_folder(settings, system.as_deref(), &data);
            app.manage(Desktop {
                config,
                settings: Mutex::new(settings),
                selected: Mutex::default(),
                job: Mutex::default(),
            });
            tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                .data_directory(data.join("WebView2"))
                .build()?;
            Ok(())
        })
        .on_webview_event(|webview, event| {
            if let WebviewEvent::DragDrop(event) = event {
                dropped(webview.app_handle(), event);
            }
        })
        .on_window_event(|window, event| match event {
            WindowEvent::DragDrop(event) => dropped(window.app_handle(), event),
            WindowEvent::CloseRequested { api, .. } => {
                if window
                    .state::<Desktop>()
                    .job
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|j| j.busy())
                {
                    api.prevent_close();
                    let _ = window.emit("confirm-exit", ());
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            settings,
            set_server,
            test_server,
            choose_files,
            choose_folder,
            open_folder,
            start,
            status,
            cancel
        ])
        .run(tauri::generate_context!())
        .expect("无法启动文件快传");
}

#[test]
fn server_addresses() {
    assert_eq!(
        normalize(" https://example.com/app/ ").unwrap(),
        "https://example.com/app"
    );
    for bad in [
        "ftp://example.com",
        "http://user:pwd@host",
        "https://host/?key=x",
        "https://host/#/",
        "example.com",
    ] {
        assert!(normalize(bad).is_err());
    }
}

#[test]
fn inaccessible_default_uses_tested_fallback() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap().join("target")).unwrap();
    let blocked = dir.path().join("下载");
    fs::write(&blocked, b"unchanged").unwrap();
    let old: Settings =
        serde_json::from_value(serde_json::json!({"base":"http://localhost","folder":blocked}))
            .unwrap();
    let old_custom = resolve_folder(old.clone(), Some(Path::new("other")), dir.path());
    assert_eq!(old_custom.folder, blocked);
    assert!(!old_custom.fallback);
    assert!(
        prepare_folder(&blocked, dir.path(), None)
            .unwrap_err()
            .contains("下载")
    );
    let new = resolve_folder(old, Some(&blocked), dir.path());
    assert_eq!(new.base, "http://localhost");
    assert_eq!(new.folder, dir.path().join("Downloads"));
    assert!(new.fallback);
    assert!(new.folder.read_dir().unwrap().next().is_none());
    assert_eq!(fs::read(blocked).unwrap(), b"unchanged");
}

#[test]
fn writable_default_is_preserved() {
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap().join("target")).unwrap();
    let folder = dir.path().join("下载");
    fs::create_dir(&folder).unwrap();
    let settings = Settings {
        base: String::new(),
        folder: folder.clone(),
        fallback: false,
        grant: None,
    };
    let chosen = resolve_folder(settings, Some(&folder), dir.path());
    assert_eq!(chosen.folder, folder);
    assert!(!chosen.fallback);
    assert!(folder.read_dir().unwrap().next().is_none());
}
