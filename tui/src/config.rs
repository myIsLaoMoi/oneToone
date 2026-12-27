use clap::Parser;
use client_common::normalize;
use serde::{Deserialize, Serialize};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Parser, Debug)]
#[command(
    version,
    about,
    after_help = "参数只预填本次任务，进入终端界面确认后按 Enter 开始。"
)]
pub struct Args {
    /// 本次使用的服务器地址（例如 http://127.0.0.1:8791）
    #[arg(short, long)]
    pub server: Option<String>,
    /// 接收文件夹
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// 六位取件码或分享链接
    #[arg(short, long, conflicts_with_all=["files","relay"])]
    pub receive: Option<String>,
    /// 先上传到服务器
    #[arg(long)]
    pub relay: bool,
    /// 要发送的文件（可多选），或单个六位取件码、分享链接
    pub files: Vec<PathBuf>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    pub base: String,
    pub folder: PathBuf,
}

pub fn config_file() -> Result<PathBuf, String> {
    if let Some(dir) = dirs::config_dir().map(|p| p.join("one-to-one-tui")) {
        let file = dir.join("settings.json");
        if file.is_file()
            || (fs::create_dir_all(&dir).is_ok() && tempfile::tempfile_in(&dir).is_ok())
        {
            return Ok(file);
        }
    }
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe
        .with_file_name("one-to-one-tui-data")
        .join("settings.json"))
}

impl Settings {
    pub fn load(file: &Path) -> io::Result<Self> {
        match fs::read(file) {
            Ok(raw) => {
                let mut s: Self = serde_json::from_slice(&raw)?;
                if !s.base.is_empty() {
                    s.base = normalize(&s.base).map_err(io::Error::other)?;
                }
                Ok(s)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self {
                base: "http://127.0.0.1:8791".into(),
                folder: env::current_dir()?,
            }),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, file: &Path) -> Result<(), String> {
        let save = || -> io::Result<()> {
            let dir = file.parent().unwrap();
            fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer_pretty(&mut tmp, self)?;
            tmp.persist(file)?;
            Ok(())
        };
        save().map_err(|e| format!("无法保存设置：{e}"))
    }
}

pub fn absolute(path: &Path) -> Result<PathBuf, String> {
    let path = if let Ok(tail) = path.strip_prefix("~") {
        dirs::home_dir().ok_or("找不到主目录")?.join(tail)
    } else {
        path.to_owned()
    };
    std::path::absolute(path).map_err(|e| e.to_string())
}

pub fn input_path(value: &str) -> Result<PathBuf, String> {
    let s = value.trim();
    let unquoted = ['"', '\'']
        .into_iter()
        .find_map(|ch| s.strip_prefix(ch)?.strip_suffix(ch))
        .unwrap_or(s);
    if unquoted.is_empty() {
        return Err("请输入路径".into());
    }
    absolute(Path::new(unquoted))
}

// Read only the code. A pasted web URL must never redirect a transfer.
pub fn ticket(text: &str) -> Result<String, String> {
    let text = text.trim();
    let code = if let Some((_, query)) = text.split_once('?') {
        query
            .split('&')
            .find_map(|p| p.strip_prefix("c="))
            .unwrap_or("")
            .to_owned()
    } else {
        text.chars()
            .filter(|c| *c != '-' && !c.is_whitespace())
            .collect()
    };
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        Ok(code)
    } else {
        Err("请输入六位数字或含取件码的分享链接".into())
    }
}
