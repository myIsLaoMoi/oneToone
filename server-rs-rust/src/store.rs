use crate::{ApiResult, Config, err};
use axum::http::StatusCode;
use rand::{Rng, distr::Alphanumeric};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Store {
    pub db: Connection,
    pub root: PathBuf,
    used: u64,
}
pub struct Transfer {
    pub id: String,
    pub sender: String,
    pub receiver: Option<String>,
    pub expires: f64,
}

impl Transfer {
    pub fn either(&self, key: &str) -> ApiResult<()> {
        if key == self.sender || self.receiver.as_deref() == Some(key) {
            Ok(())
        } else {
            Err(err(StatusCode::FORBIDDEN, "密钥无效"))
        }
    }
    pub fn sender(&self, key: &str) -> ApiResult<()> {
        check_key(key, Some(&self.sender), "发送方密钥无效")
    }
    pub fn receiver(&self, key: &str) -> ApiResult<()> {
        check_key(key, self.receiver.as_deref(), "接收方密钥无效")
    }
}
fn check_key(key: &str, expected: Option<&str>, message: &str) -> ApiResult<()> {
    if key.is_empty() {
        return Err(err(StatusCode::UNAUTHORIZED, "缺少访问密钥"));
    }
    if Some(key) != expected {
        return Err(err(StatusCode::FORBIDDEN, message));
    }
    Ok(())
}

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}
pub fn random_key() -> String {
    rand::rng()
        .sample_iter(Alphanumeric)
        .take(32)
        .map(char::from)
        .collect()
}

fn disk_size(dir: &Path) -> io::Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(dir)? {
        let e = entry?;
        let meta = e.metadata()?;
        if meta.is_file() {
            total += meta.len()
        } else if meta.is_dir() {
            total += disk_size(&e.path())?
        }
    }
    Ok(total)
}

impl Store {
    pub fn open(cfg: &Config) -> ApiResult<Self> {
        let root = cfg.data.join("files");
        fs::create_dir_all(&root)?;
        let db = Connection::open(cfg.data.join("transfer.db"))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.execute_batch(include_str!("schema.sql"))?;
        Ok(Self {
            used: disk_size(&root)?,
            db,
            root,
        })
    }
    pub fn part(&self, id: &str, idx: i64) -> PathBuf {
        self.root.join(id).join(format!("{idx}.part"))
    }
    pub fn lookup(&self, token: &str) -> ApiResult<Transfer> {
        let t = self
            .db
            .query_row(
                "SELECT id,sender_key,receiver_key,expires_at FROM transfer WHERE token=?",
                [token],
                |r| {
                    Ok(Transfer {
                        id: r.get(0)?,
                        sender: r.get(1)?,
                        receiver: r.get(2)?,
                        expires: r.get(3)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "传输不存在或已失效"))?;
        if t.expires <= now() {
            return Err(err(StatusCode::GONE, "传输已过期"));
        }
        Ok(t)
    }
    pub fn files(&self, id: &str) -> ApiResult<Vec<Value>> {
        let mut stmt = self.db.prepare(
            "SELECT idx,name,size,mime,received,sha256,status FROM file WHERE transfer_id=? ORDER BY idx"
        )?;
        let rows = stmt.query_map([id], |r| {
            Ok(json!({
                "idx":r.get::<_,i64>(0)?, "name":r.get::<_,String>(1)?,
                "size":r.get::<_,i64>(2)?, "mime":r.get::<_,String>(3)?,
                "received":r.get::<_,i64>(4)?, "sha256":r.get::<_,Option<String>>(5)?,
                "status":r.get::<_,String>(6)?
            }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    pub fn payload(&self, id: &str, cfg: &Config) -> ApiResult<Value> {
        let files = self.files(id)?;
        Ok(self
            .db
            .query_row("SELECT * FROM transfer WHERE id=?", [id], |r| {
                Ok(json!({
                    "token": r.get::<_, String>("token")?,
                    "code": r.get::<_, String>("code")?,
                    "transport": r.get::<_, String>("transport")?,
                    "status": r.get::<_, String>("status")?,
                    "created_at": r.get::<_, f64>("created_at")?,
                    "code_expires_at": r.get::<_, f64>("code_expires_at")?,
                    "expires_at": r.get::<_, f64>("expires_at")?,
                    "joined": r.get::<_, Option<String>>("receiver_key")?.is_some(),
                    "files": files,
                    "stun": cfg.stun,
                    "p2p_chunk_size": cfg.p2p_chunk,
                    "relay_chunk_size": cfg.relay_chunk,
                    "p2p_timeout_ms": cfg.p2p_timeout
                }))
            })?)
    }
    pub fn new_code(&self) -> ApiResult<String> {
        let mut query = self
            .db
            .prepare("SELECT 1 FROM transfer WHERE code=? AND expires_at>?")?;
        for _ in 0..50 {
            let code = format!("{:06}", rand::rng().random_range(0..1_000_000));
            if !query.exists(params![code, now()])? {
                return Ok(code);
            }
        }
        Err(err(StatusCode::SERVICE_UNAVAILABLE, "暂时无法分配验证码"))
    }
    pub fn check_space(&self, additional: u64, quota: u64) -> ApiResult<()> {
        if additional > quota.saturating_sub(self.used) {
            return Err(err(
                StatusCode::INSUFFICIENT_STORAGE,
                "服务器存储空间不足，请稍后再试",
            ));
        }
        Ok(())
    }
    pub fn relay(db: &Connection, id: &str) -> ApiResult<()> {
        db.execute(
            "UPDATE transfer SET transport='relay',status='relaying' WHERE id=? AND transport!='relay'",
            [id],
        )?;
        Ok(())
    }
    pub fn write(
        &mut self,
        id: &str,
        idx: i64,
        offset: u64,
        bytes: &[u8],
        quota: u64,
    ) -> ApiResult<Value> {
        let size: u64 = self
            .db
            .query_row(
                "SELECT size FROM file WHERE transfer_id=? AND idx=?",
                params![id, idx],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "文件不存在"))?;
        if bytes.is_empty() {
            return Err(err(StatusCode::BAD_REQUEST, "空数据块"));
        }
        let received = offset
            .checked_add(bytes.len() as u64)
            .filter(|n| *n <= size)
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, "数据超出文件声明大小"))?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(self.part(id, idx))?;
        let current = file.metadata()?.len();
        if offset > current {
            return Err(err(
                StatusCode::CONFLICT,
                format!("偏移不连续：服务器已有 {current} 字节，请求从 {offset} 开始"),
            ));
        }
        // Progress reports can refer to P2P bytes. Account only for the size on disk.
        self.check_space(received.saturating_sub(current), quota)?;
        file.seek(SeekFrom::Start(offset))?;
        let result = file.write_all(bytes).and_then(|_| file.set_len(received));
        self.used = self.used.saturating_sub(current) + file.metadata()?.len();
        result?;
        let tx = self.db.transaction()?;
        let status = if received == size {
            "uploaded"
        } else {
            "uploading"
        };
        tx.execute(
            "UPDATE file SET received=?,status=? WHERE transfer_id=? AND idx=?",
            params![received, status, id, idx],
        )?;
        Self::relay(&tx, id)?;
        tx.commit()?;
        Ok(json!({"idx":idx,"received":received,"size":size}))
    }
    pub fn remove(&mut self, id: &str) -> ApiResult<()> {
        let dir = self.root.join(id);
        if dir.try_exists()? {
            let size = disk_size(&dir)?;
            fs::remove_dir_all(dir)?;
            self.used = self.used.saturating_sub(size);
        }
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM file WHERE transfer_id=?", [id])?;
        tx.execute("DELETE FROM transfer WHERE id=?", [id])?;
        tx.commit()?;
        Ok(())
    }
    pub fn cleanup(&mut self) -> ApiResult<Vec<String>> {
        let mut ids = self
            .db
            .prepare("SELECT id FROM transfer WHERE expires_at<=?")?
            .query_map([now()], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        ids.retain(|id| match self.remove(id) {
            Ok(()) => true,
            Err(e) => {
                tracing::error!("cleanup failed: {e:?}");
                false
            }
        });
        Ok(ids)
    }
}
