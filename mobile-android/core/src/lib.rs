mod peer;
mod relay;

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, RequestBuilder, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{fs::File, io::AsyncReadExt, sync::watch, time::sleep};

uniffi::setup_scaffolding!();

#[derive(Clone, uniffi::Record)]
pub struct Source {
    pub name: String,
    pub mime: String,
}

#[derive(Clone, Default, uniffi::Record)]
pub struct Snapshot {
    pub message: String,
    pub code: String,
    pub names: Vec<String>,
    pub transferred: i64,
    pub total: i64,
    pub speed: i64,
    pub relayed: bool,
    pub complete: bool,
    pub failed: bool,
}

#[derive(uniffi::Object)]
pub struct Transfer {
    state: Mutex<Snapshot>,
    stop: watch::Sender<bool>,
}

#[uniffi::export]
impl Transfer {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            stop: watch::channel(false).0,
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.stop.send_replace(true);
    }

    // Run once on a worker thread. Only metadata crosses the Kotlin boundary.
    pub fn run(
        &self,
        base: String,
        folder: String,
        sources: Vec<Source>,
        code: String,
        relay: bool,
    ) {
        self.run_with(
            &base,
            Files::Staged(Path::new(&folder)),
            sources,
            code,
            relay,
        );
    }
}

// Android stages numbered files. Desktop senders can stream selected originals
// directly, even when the files are on different drives.
#[derive(Clone, Copy)]
enum Files<'a> {
    Staged(&'a Path),
    Originals(&'a [PathBuf]),
}

impl Files<'_> {
    fn path(self, idx: usize) -> PathBuf {
        match self {
            Self::Staged(folder) => folder.join(format!("{idx}.part")),
            Self::Originals(paths) => paths[idx].clone(),
        }
    }
}

impl Transfer {
    pub fn send_paths(&self, base: &str, files: Vec<(Source, PathBuf)>, relay: bool) {
        let (sources, paths): (Vec<_>, Vec<_>) = files.into_iter().unzip();
        self.run_with(
            base,
            Files::Originals(&paths),
            sources,
            String::new(),
            relay,
        );
    }

    fn run_with(
        &self,
        base: &str,
        files: Files<'_>,
        sources: Vec<Source>,
        code: String,
        relay: bool,
    ) {
        let mut stop = self.stop.subscribe();
        let result = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .context("无法启动传输线程")
            .and_then(|rt| {
                rt.block_on(async {
                    tokio::select! {
                        biased;
                        _ = stop.wait_for(|v| *v) => bail!("已停止传输"),
                        result = self.execute(base, files, sources, code, relay) => result,
                    }
                })
            });
        let mut state = self.state.lock().unwrap();
        state.speed = 0;
        match result {
            Ok(message) => {
                state.message = message.into();
                state.complete = true;
            }
            Err(error) => {
                state.message = error.to_string();
                state.failed = true;
            }
        }
    }
}

#[derive(Deserialize)]
struct Info {
    token: String,
    code: String,
    sender_key: Option<String>,
    receiver_key: Option<String>,
    transport: String,
    files: Vec<Entry>,
    stun: Vec<String>,
    relay_chunk_size: usize,
    p2p_chunk_size: usize,
    p2p_timeout_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    idx: usize,
    name: String,
    size: u64,
    mime: String,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    status: String,
}

struct Session<'a> {
    owner: &'a Transfer,
    client: Client,
    info: Info,
    base: String,
    key: String,
    files: Files<'a>,
    sending: bool,
}

struct Meter<'a> {
    owner: &'a Transfer,
    at: Instant,
    bytes: u64,
}

impl Meter<'_> {
    fn update(&mut self, bytes: u64) {
        let elapsed = self.at.elapsed().as_secs_f64();
        let mut state = self.owner.state.lock().unwrap();
        if bytes < self.bytes || elapsed >= 0.5 {
            state.speed = (bytes.saturating_sub(self.bytes) as f64 / elapsed) as i64;
            self.bytes = bytes;
            self.at = Instant::now();
        }
        state.transferred = bytes as i64;
    }
}

impl Transfer {
    fn phase(&self, message: &str) -> Meter<'_> {
        let mut state = self.state.lock().unwrap();
        state.message = message.to_owned();
        state.speed = 0;
        state.transferred = 0;
        Meter {
            owner: self,
            at: Instant::now(),
            bytes: 0,
        }
    }

    async fn execute(
        &self,
        base: &str,
        files: Files<'_>,
        sources: Vec<Source>,
        code: String,
        force: bool,
    ) -> Result<&'static str> {
        let url = Url::parse(base.trim()).context("请输入完整的服务器地址")?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "服务器地址格式不正确"
        );
        let base = url.as_str().trim_end_matches('/').to_owned();
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(12))
            .read_timeout(Duration::from_secs(30))
            .build()?;
        let api = format!("{base}/api/transfers");
        let sending = !sources.is_empty();
        ensure!(
            sending || matches!(files, Files::Staged(_)),
            "请选择要发送的文件"
        );
        let (info, key) = if sending {
            let mut entries = Vec::new();
            for (idx, src) in sources.into_iter().enumerate() {
                let size = tokio::fs::metadata(files.path(idx))
                    .await
                    .context("无法读取所选文件")?
                    .len();
                entries.push(Entry {
                    idx,
                    size,
                    name: src.name,
                    mime: src.mime,
                    sha256: None,
                    status: String::new(),
                });
            }
            self.describe(&entries)?;
            let mut meter = self.phase("正在计算 SHA-256");
            let mut hashes = Vec::new();
            for entry in &entries {
                let hash = digest(files, entry, &mut meter).await?;
                hashes.push(json!({"idx":entry.idx,"sha256":hash}));
            }
            self.phase("正在创建传输");
            let mut info: Info = serde_json::from_value(
                request(client.post(&api).json(&json!({"files": entries}))).await?,
            )?;
            let key = info.sender_key.take().context("缺少发送凭证")?;
            validate(&info, &key)?;
            ensure!(
                info.files.len() == entries.len()
                    && info
                        .files
                        .iter()
                        .zip(&entries)
                        .all(|(a, b)| a.size == b.size),
                "文件清单不匹配"
            );
            request(
                client
                    .post(format!("{api}/{}/verify", info.token))
                    .query(&[("key", &key)])
                    .json(&json!({"files":hashes})),
            )
            .await?;
            for (f, h) in info.files.iter_mut().zip(hashes) {
                f.sha256 = h["sha256"].as_str().map(str::to_owned);
            }
            (info, key)
        } else {
            ensure!(
                code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()),
                "请输入六位数字取件码"
            );
            self.phase("正在查找文件");
            let mut info: Info = serde_json::from_value(
                request(
                    client
                        .post(format!("{api}/join"))
                        .json(&json!({"code":code})),
                )
                .await?,
            )?;
            let key = info.receiver_key.take().context("缺少接收凭证")?;
            validate(&info, &key)?;
            self.describe(&info.files)?;
            for entry in &info.files {
                File::create(files.path(entry.idx))
                    .await
                    .context("无法创建接收文件")?;
            }
            (info, key)
        };
        self.state.lock().unwrap().code = info.code.clone();
        let session = Session {
            owner: self,
            client,
            info,
            base,
            key,
            files,
            sending,
        };
        let direct = !force && session.info.transport != "relay" && session.direct().await?;
        if !direct {
            self.state.lock().unwrap().relayed = true;
            session.relay().await?;
        }
        if sending {
            return Ok(if direct {
                "直连发送完成"
            } else {
                "已上传到服务器，对方可凭取件码下载"
            });
        }
        if direct {
            // The receiver verified each file before sending its acknowledgement.
            return Ok("直连校验通过，请选择保存位置");
        }
        let mut meter = self.phase("正在校验接收文件");
        for entry in &session.info.files {
            let hash = digest(files, entry, &mut meter).await?;
            ensure!(
                entry.sha256.as_deref() == Some(&hash),
                "文件「{}」校验失败，未保存",
                entry.name
            );
        }
        Ok("SHA-256 校验通过，请选择保存位置")
    }

    fn describe(&self, entries: &[Entry]) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        state.total = entries
            .iter()
            .try_fold(0i64, |sum, e| sum.checked_add(i64::try_from(e.size).ok()?))
            .context("文件过大")?;
        state.names = entries.iter().map(|e| e.name.clone()).collect();
        Ok(())
    }
}

fn validate(info: &Info, key: &str) -> Result<()> {
    ensure!(
        !key.is_empty()
            && !info.token.is_empty()
            && info
                .token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "传输标识无效"
    );
    ensure!(
        !info.files.is_empty()
            && info
                .files
                .iter()
                .enumerate()
                .all(|(i, f)| f.idx == i && !f.name.is_empty()),
        "文件清单无效"
    );
    Ok(())
}

async fn digest(files: Files<'_>, entry: &Entry, meter: &mut Meter<'_>) -> Result<String> {
    let mut file = File::open(files.path(entry.idx)).await?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    let base = meter.owner.state.lock().unwrap().transferred as u64;
    let mut read = 0;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        read += n as u64;
        meter.update(base + read);
    }
    ensure!(read == entry.size, "文件大小不符");
    Ok(format!("{:x}", hash.finalize()))
}

async fn request(builder: RequestBuilder) -> Result<Value> {
    let mut response = builder
        .send()
        .await
        .context("无法连接服务器，请检查网络和地址")?;
    let status = response.status();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.context("读取响应失败")? {
        ensure!(
            bytes.len() + chunk.len() <= 2 * 1024 * 1024,
            "服务器响应过大"
        );
        bytes.extend_from_slice(&chunk);
    }
    let data: Value = serde_json::from_slice(&bytes).context("服务器响应格式错误")?;
    if !status.is_success() {
        bail!("{}", data["detail"].as_str().unwrap_or("服务器拒绝请求"));
    }
    Ok(data)
}

impl Session<'_> {
    fn url(&self, suffix: &str) -> String {
        format!("{}/api/transfers/{}{}", self.base, self.info.token, suffix)
    }

    fn auth(&self, builder: RequestBuilder) -> RequestBuilder {
        builder.query(&[("key", &self.key)])
    }

    async fn current(&self) -> Result<Info> {
        Ok(serde_json::from_value(
            request(self.auth(self.client.get(self.url("")))).await?,
        )?)
    }
}
