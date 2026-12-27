#[cfg(windows)]
use crate::folders;
#[cfg(windows)]
pub use crate::folders::Grant;
#[cfg(not(windows))]
pub type Grant = ();
use serde::Serialize;
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tempfile::{Builder, TempDir, TempPath};
use transfer_core::{Snapshot, Source, Transfer};

#[derive(Clone, Serialize)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
}

pub fn inspect(paths: Vec<PathBuf>) -> Result<Vec<Item>, String> {
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .ok_or("请选择文件")?
                .to_string_lossy()
                .into_owned();
            let meta = path.metadata().map_err(|_| format!("无法读取「{name}」"))?;
            if !meta.is_file() || !path.is_absolute() {
                return Err(format!("请添加普通文件，暂不支持「{name}」"));
            }
            Ok(Item {
                name,
                path,
                size: meta.len(),
            })
        })
        .collect()
}

pub enum Request {
    Send { items: Vec<Item>, relay: bool },
    Receive { code: String, stage: Destination },
}

#[derive(Debug)]
pub struct Destination {
    pub folder: PathBuf,
    pub grant: Option<Grant>,
    stage: TempDir,
}

fn local_stage(dir: &Path) -> std::io::Result<TempDir> {
    let stage = Builder::new().prefix(".one-to-one-").tempdir_in(dir)?;
    std::fs::File::create_new(stage.path().join("probe"))?;
    Ok(stage)
}

fn private_stage(data: &Path) -> std::io::Result<TempDir> {
    std::fs::create_dir_all(data)?;
    local_stage(data)
}

#[derive(Debug)]
pub enum FolderError {
    NeedsPicker(String),
    Other(String),
}

impl FolderError {
    pub fn message(self) -> String {
        match self {
            Self::NeedsPicker(s) | Self::Other(s) => s,
        }
    }
}

// Prefer same-volume staging for large transfers. If Windows only permits
// creating files, or requires a picked folder, stage in our private directory.
pub fn prepare_folder(
    folder: &Path,
    data: &Path,
    grant: Option<&Grant>,
) -> Result<Destination, String> {
    try_prepare_folder(folder, data, grant).map_err(FolderError::message)
}

pub fn try_prepare_folder(
    folder: &Path,
    data: &Path,
    grant: Option<&Grant>,
) -> Result<Destination, FolderError> {
    use FolderError::Other;
    if !folder.is_absolute() || folder.metadata().is_ok_and(|m| !m.is_dir()) {
        return Err(Other(format!(
            "目录「{}」不可用，请重新选择。",
            folder.display()
        )));
    }
    let direct = tempfile::NamedTempFile::new_in(folder).and_then(|probe| probe.close());
    let (stage, access) = match direct {
        Ok(()) => (local_stage(folder).or_else(|_| private_stage(data)), None),
        #[cfg(not(windows))]
        Err(error) => return Err(Other(format!("无法写入「{}」：{error}", folder.display()))),
        #[cfg(windows)]
        Err(error) => {
            if error.kind() != ErrorKind::PermissionDenied {
                return Err(Other(format!("无法写入「{}」：{error}", folder.display())));
            }
            let access = folders::check(folder, grant).map_err(|_| {
                FolderError::NeedsPicker(format!(
                    "请在 Windows 文件夹选择器中重新选择「{}」并确认写入权限。",
                    folder.display()
                ))
            })?;
            (private_stage(data), Some(access))
        }
    };
    Ok(Destination {
        folder: folder.to_owned(),
        grant: access,
        stage: stage.map_err(|e| Other(format!("无法创建接收缓存（{e}）")))?,
    })
}

impl Destination {
    fn save(&self, part: &Path, name: &str) -> Result<String, String> {
        #[cfg(windows)]
        if let Some(grant) = &self.grant {
            return folders::export(part, grant, &safe_name(name)).map_err(|e| e.to_string());
        }
        if self.stage.path().parent() == Some(self.folder.as_path()) {
            return publish(part, &self.folder, name).map_err(|e| e.to_string());
        }
        // The destination may be a different volume. Never expose a partial
        // download under its final filename or replace an existing file.
        let copy = || -> std::io::Result<String> {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.folder)?;
            std::io::copy(&mut std::fs::File::open(part)?, tmp.as_file_mut())?;
            tmp.as_file().sync_all()?;
            let tmp = tmp.into_temp_path();
            publish(&tmp, &self.folder, name)
        };
        copy().map_err(|e| e.to_string())
    }
}

pub struct Job {
    core: Arc<Transfer>,
    result: Mutex<Option<Result<Vec<String>, String>>>,
}

#[derive(Serialize)]
pub struct Progress {
    pub message: String,
    pub code: String,
    pub names: Vec<String>,
    pub transferred: i64,
    pub total: i64,
    pub speed: i64,
    pub relayed: bool,
    pub done: bool,
    pub failed: bool,
}

impl Default for Job {
    fn default() -> Self {
        Self::new()
    }
}

impl Job {
    pub fn new() -> Self {
        Self {
            core: Transfer::new(),
            result: Mutex::new(None),
        }
    }

    pub fn busy(&self) -> bool {
        self.result.lock().unwrap().is_none()
    }
    pub fn cancel(&self) {
        self.core.cancel()
    }

    pub fn progress(&self) -> Progress {
        let result = self.result.lock().unwrap();
        let Snapshot {
            mut message,
            code,
            mut names,
            transferred,
            total,
            speed,
            relayed,
            complete,
            ..
        } = self.core.snapshot();
        match &*result {
            Some(Err(error)) => message.clone_from(error),
            Some(Ok(saved)) if !saved.is_empty() => {
                message = "校验通过，文件已保存".into();
                names.clone_from(saved);
            }
            None if complete => message = "正在完成传输".into(),
            None if message.is_empty() => message = "正在准备文件".into(),
            _ => {}
        }
        Progress {
            message,
            code,
            names,
            transferred,
            total,
            speed,
            relayed,
            done: result.is_some(),
            failed: matches!(*result, Some(Err(_))),
        }
    }

    pub fn run(&self, base: String, request: Request) {
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.execute(base, request)))
                .unwrap_or_else(|_| Err("传输线程异常退出，请重试".into()));
        *self.result.lock().unwrap() = Some(outcome);
    }

    fn execute(&self, base: String, request: Request) -> Result<Vec<String>, String> {
        match request {
            Request::Send { items, relay } => {
                let files = items
                    .into_iter()
                    .map(|item| {
                        let mime = mime_guess::from_path(&item.path)
                            .first_or_octet_stream()
                            .to_string();
                        (
                            Source {
                                name: item.name,
                                mime,
                            },
                            item.path,
                        )
                    })
                    .collect();
                self.core.send_paths(&base, files, relay);
                let state = self.core.snapshot();
                if !state.complete {
                    return Err(state.message);
                }
                Ok(vec![])
            }
            Request::Receive { code, stage } => {
                self.core.run(
                    base,
                    stage
                        .stage
                        .path()
                        .to_str()
                        .ok_or("目录名称无效")?
                        .to_owned(),
                    vec![],
                    code,
                    false,
                );
                let state = self.core.snapshot();
                if !state.complete {
                    return Err(state.message);
                }
                let mut saved = Vec::new();
                for (idx, name) in state.names.iter().enumerate() {
                    let part = stage.stage.path().join(format!("{idx}.part"));
                    match stage.save(&part, name) {
                        Ok(actual) => saved.push(actual),
                        Err(e) => {
                            let remaining = stage.stage.keep();
                            return Err(format!(
                                "已保存 {} 个文件。其余已校验文件保留在 {}（{}）",
                                saved.len(),
                                remaining.display(),
                                e
                            ));
                        }
                    }
                }
                Ok(saved)
            }
        }
    }
}

// Accept one portable filename. Leave room for a suffix under both UTF-16
// (Windows) and byte-based (Unix) limits, and avoid Windows device names.
fn safe_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control()
                || r#"<>:"/\|?*"#.contains(c)
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_end_matches([' ', '.']);
    if clean.is_empty() {
        return "未命名文件".into();
    }
    let stem = clean
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    });
    let mut result = if reserved {
        String::from("_")
    } else {
        String::new()
    };
    if clean.encode_utf16().count() > 220 || (!cfg!(windows) && clean.len() > 230) {
        let ext = clean
            .rsplit_once('.')
            .map(|(_, ext)| ext)
            .filter(|s| s.len() <= 16);
        for c in clean.chars().take(98) {
            if !cfg!(windows) && result.len() + c.len_utf8() > 210 {
                break;
            }
            result.push(c);
        }
        if let Some(ext) = ext {
            result.push('.');
            result.push_str(ext);
        }
    } else {
        result.push_str(clean);
    }
    result.trim_end_matches([' ', '.']).to_owned()
}

fn publish(part: &Path, folder: &Path, name: &str) -> std::io::Result<String> {
    let name = safe_name(name);
    let path = Path::new(&name);
    let stem = path.file_stem().unwrap().to_string_lossy();
    let ext = path
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    let mut temp = TempPath::try_from_path(part)?;
    for i in 0..=9999 {
        let candidate = if i == 0 {
            name.clone()
        } else {
            format!("{stem} ({i}){ext}")
        };
        match temp.persist_noclobber(folder.join(&candidate)) {
            Ok(()) => return Ok(candidate),
            Err(e) => {
                temp = e.path;
                if e.error.kind() != ErrorKind::AlreadyExists {
                    temp.disable_cleanup(true);
                    return Err(e.error);
                }
            }
        }
    }
    temp.disable_cleanup(true);
    Err(ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests;
