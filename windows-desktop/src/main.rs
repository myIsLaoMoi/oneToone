#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use client_common::{folders, normalize, transfer};

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{
    AppHandle, DragDropEvent, Emitter, Manager, State, WebviewEvent, WebviewWindow, WindowEvent,
};
use transfer::{
    FolderError, Item, Job, Progress, Request, inspect, prepare_folder, try_prepare_folder,
};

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
    // A valid Downloads directory may only need a fresh Windows selection.
    // Never replace it with a private path just because the grant expired.
    let fallback = data.join("Downloads");
    if system == Some(settings.folder.as_path())
        && matches!(
            try_prepare_folder(&settings.folder, data, None),
            Err(FolderError::Other(_))
        )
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
    client_common::test_server(value).await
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
    let data = state.config.parent().unwrap().to_owned();
    if let Some(path) = typed {
        let grant = current.grant.filter(|_| path == current.folder);
        let stage_dir = data.clone();
        let result = tauri::async_runtime::spawn_blocking(move || {
            let dest = try_prepare_folder(&path, &stage_dir, grant.as_ref())?;
            Ok((path, grant.or(dest.grant)))
        })
        .await
        .map_err(|_| "无法检查保存目录")?;
        match result {
            Ok(next) => {
                return state
                    .update(|s| {
                        (s.folder, s.grant) = next;
                        s.fallback = false;
                    })
                    .map(Some);
            }
            Err(FolderError::Other(message)) => return Err(message),
            Err(FolderError::NeedsPicker(_)) => {}
        }
    }
    let (path, grant) = {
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
    let next = tauri::async_runtime::spawn_blocking(move || {
        let dest =
            try_prepare_folder(&path, &data, grant.as_ref()).map_err(|error| match error {
                FolderError::NeedsPicker(_) if grant.is_some() => format!(
                    "Windows 仍不允许写入「{}」，请检查目录权限或选择其他位置",
                    path.display()
                ),
                other => other.message(),
            })?;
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
) -> Result<bool, String> {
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
        let result = tauri::async_runtime::spawn_blocking(move || {
            try_prepare_folder(&folder, &data, grant.as_ref())
        })
        .await
        .map_err(|_| "无法检查保存目录")?;
        let stage = match result {
            Ok(stage) => stage,
            Err(FolderError::NeedsPicker(_)) => return Ok(false),
            Err(FolderError::Other(message)) => return Err(message),
        };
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
    Ok(true)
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
