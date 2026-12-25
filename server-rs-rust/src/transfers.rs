use crate::{
    ApiError, ApiResult, App, err,
    store::{Store, now, random_key},
};
use axum::{
    Json,
    body::{Body, Bytes, to_bytes},
    extract::{ConnectInfo, Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    net::{IpAddr, SocketAddr},
    time::Instant,
};

type Reply = ApiResult<Json<Value>>;
#[derive(Deserialize, Default)]
pub struct KeyQuery {
    #[serde(default)]
    pub key: String,
}

pub async fn config(State(app): State<App>) -> Json<Value> {
    let c = &app.cfg;
    Json(json!({
        "stun":c.stun,"max_file_size":c.max_size,"max_files":c.max_files,
        "p2p_chunk_size":c.p2p_chunk,"relay_chunk_size":c.relay_chunk,
        "p2p_timeout_ms":c.p2p_timeout,"retention_hours":c.retention
    }))
}

#[derive(Deserialize)]
pub struct Create {
    #[serde(default)]
    files: Vec<FileIn>,
}
#[derive(Deserialize)]
struct FileIn {
    name: String,
    size: i64,
    #[serde(default)]
    mime: String,
}
pub async fn create(State(app): State<App>, body: Result<Json<Create>, JsonRejection>) -> Reply {
    let Json(mut input) = body.map_err(|_| err(StatusCode::BAD_REQUEST, "文件信息不完整"))?;
    if input.files.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "没有文件"));
    }
    if input.files.len() > app.cfg.max_files {
        return Err(err(
            StatusCode::BAD_REQUEST,
            format!("文件数量超过上限 {}", app.cfg.max_files),
        ));
    }
    let mut total = 0u64;
    for f in &mut input.files {
        f.name = f.name.trim().chars().take(255).collect();
        f.mime = f.mime.chars().take(120).collect();
        if f.name.is_empty() || f.size < 0 {
            return Err(err(StatusCode::BAD_REQUEST, "文件信息不完整"));
        }
        if f.size > app.cfg.max_size {
            return Err(err(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("{} 超过单文件上限", f.name),
            ));
        }
        total = total.saturating_add(f.size as u64);
    }
    app.run(move |s, cfg| {
        s.check_space(total, cfg.quota)?;
        let id = random_key();
        let token = random_key();
        let key = random_key();
        let code = s.new_code()?;
        let time = now();
        let code_expires = time + cfg.ttl as f64 * 60.;
        let expires = time + cfg.retention as f64 * 3600.;
        let dir = s.root.join(&id);
        fs::create_dir(&dir)?;
        let mut prepare = || -> ApiResult<()> {
            let tx = s.db.transaction()?;
            tx.execute(
                "INSERT INTO transfer(id,code,token,sender_key,created_at,code_expires_at,expires_at)
                 VALUES(?,?,?,?,?,?,?)",
                params![id, code, token, key, time, code_expires, expires],
            )?;
            for (idx, f) in input.files.iter().enumerate() {
                fs::File::create_new(dir.join(format!("{idx}.part")))?;
                let status = if f.size == 0 { "uploaded" } else { "pending" };
                tx.execute(
                    "INSERT INTO file(transfer_id,idx,name,size,mime,status) VALUES(?,?,?,?,?,?)",
                    params![id, idx, f.name, f.size, f.mime, status],
                )?;
            }
            tx.commit()?;
            Ok(())
        };
        if let Err(e) = prepare() {
            let _ = fs::remove_dir_all(dir);
            return Err(e);
        }
        let mut out = s.payload(&id, cfg)?;
        out["sender_key"] = json!(key);
        Ok(Json(out))
    })
    .await
}

#[derive(Default)]
pub struct Attempts {
    hits: HashMap<IpAddr, VecDeque<Instant>>,
    last_prune: Option<Instant>,
}
impl Attempts {
    fn allow(&mut self, ip: IpAddr, min: usize, hour: usize) -> bool {
        let now = Instant::now();
        let prune = |q: &mut VecDeque<Instant>| {
            while q
                .front()
                .is_some_and(|t| now.duration_since(*t).as_secs_f64() > 3600.)
            {
                q.pop_front();
            }
        };
        if self
            .last_prune
            .is_none_or(|t| now.duration_since(t).as_secs() >= 60)
        {
            self.hits.retain(|_, q| {
                prune(q);
                !q.is_empty()
            });
            self.last_prune = Some(now);
        }
        let q = self.hits.entry(ip).or_default();
        prune(q);
        if q.len() >= hour
            || q.iter()
                .rev()
                .take_while(|t| now.duration_since(**t).as_secs_f64() <= 60.)
                .count()
                >= min
        {
            return false;
        }
        q.push_back(now);
        true
    }
}

pub async fn join(
    State(app): State<App>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Reply {
    let code = body
        .ok()
        .and_then(|Json(b)| match &b["code"] {
            Value::String(s) => Some(s.trim().to_owned()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "请输入验证码"))?;
    let mut ip = addr.ip();
    if ip.is_loopback()
        && let Some(forwarded) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.rsplit(',').next())
            .and_then(|s| s.trim().parse().ok())
    {
        ip = forwarded
    }
    if !app
        .attempts
        .lock()
        .await
        .allow(ip, app.cfg.min_limit, app.cfg.hour_limit)
    {
        return Err(err(
            StatusCode::TOO_MANY_REQUESTS,
            "尝试过于频繁，请稍后再试",
        ));
    }
    app.run(move |s, cfg| {
        let (id, existing): (String, Option<String>) =
            s.db.query_row(
                "SELECT id,receiver_key FROM transfer WHERE code=? AND expires_at>?",
                params![code, now()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "验证码无效或已过期"))?;
        let key = if let Some(key) = existing {
            key
        } else {
            let key = random_key();
            s.db.execute(
                "UPDATE transfer SET receiver_key=?,status='joined' WHERE id=?",
                params![key, id],
            )?;
            key
        };
        let mut out = s.payload(&id, cfg)?;
        out["receiver_key"] = json!(key);
        Ok(Json(out))
    })
    .await
}

pub async fn get_transfer(
    State(app): State<App>,
    Path(token): Path<String>,
    Query(q): Query<KeyQuery>,
) -> Reply {
    app.with_transfer(token, move |s, cfg, t| {
        t.either(&q.key)?;
        Ok(Json(s.payload(&t.id, cfg)?))
    })
    .await
}

#[derive(Deserialize)]
pub struct Chunk {
    #[serde(default)]
    key: String,
    idx: i64,
    #[serde(default)]
    offset: u64,
}
pub async fn upload(
    State(app): State<App>,
    Path(token): Path<String>,
    Query(q): Query<Chunk>,
    body: Body,
) -> Reply {
    // Never hold the database lock while waiting for a network body.
    let key = q.key;
    app.with_transfer(token.clone(), move |_, _, t| t.sender(&key))
        .await?;
    let _permit = app.uploads.acquire().await.unwrap();
    let bytes = to_bytes(body, app.cfg.relay_chunk)
        .await
        .map_err(|_| err(StatusCode::PAYLOAD_TOO_LARGE, "数据块超过上限"))?;
    app.with_transfer(token, move |s, cfg, t| {
        Ok(Json(s.write(&t.id, q.idx, q.offset, &bytes, cfg.quota)?))
    })
    .await
}

fn bad_body(_: JsonRejection) -> ApiError {
    err(StatusCode::BAD_REQUEST, "请求格式不正确")
}
pub async fn progress(
    State(app): State<App>,
    Path(token): Path<String>,
    Query(q): Query<KeyQuery>,
    body: Result<Json<Value>, JsonRejection>,
) -> Reply {
    let Json(body) = body.map_err(bad_body)?;
    app.with_transfer(token, move |s, _, t| {
        t.receiver(&q.key)?;
        let tx = s.db.transaction()?;
        for f in body["files"].as_array().into_iter().flatten() {
            if let (Some(idx), Some(received)) = (f["idx"].as_i64(), f["received"].as_i64()) {
                let hash = hash_of(f);
                tx.execute(
                    "UPDATE file SET received=?1,sha256=COALESCE(?2,sha256)
                    WHERE transfer_id=?3 AND idx=?4 AND ?1 BETWEEN 0 AND size",
                    params![received, hash, t.id, idx],
                )?;
            }
        }
        tx.commit()?;
        Ok(Json(json!({"ok":true})))
    })
    .await
}
fn hash_of(f: &Value) -> Option<String> {
    f["sha256"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect())
}
pub async fn verify(
    State(app): State<App>,
    Path(token): Path<String>,
    Query(q): Query<KeyQuery>,
    body: Result<Json<Value>, JsonRejection>,
) -> Reply {
    let Json(body) = body.map_err(bad_body)?;
    app.with_transfer(token, move |s, _, t| {
        t.sender(&q.key)?;
        let tx = s.db.transaction()?;
        for f in body["files"].as_array().into_iter().flatten() {
            if let (Some(idx), Some(hash)) = (f["idx"].as_i64(), hash_of(f)) {
                tx.execute(
                    "UPDATE file SET sha256=? WHERE transfer_id=? AND idx=?",
                    params![hash, t.id, idx],
                )?;
            }
        }
        tx.commit()?;
        Ok(Json(json!({"ok":true,"files":s.files(&t.id)?})))
    })
    .await
}

pub async fn relay(
    State(app): State<App>,
    Path(token): Path<String>,
    Query(q): Query<KeyQuery>,
    body: Bytes,
) -> Reply {
    let reason = if body.is_empty() {
        String::new()
    } else {
        let v: Value = serde_json::from_slice(&body)
            .map_err(|_| err(StatusCode::BAD_REQUEST, "请求格式不正确"))?;
        v["reason"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(120)
            .collect()
    };
    app.with_transfer(token, move |s, _, t| {
        t.either(&q.key)?;
        Store::relay(&s.db, &t.id)?;
        Ok(Json(json!({"ok":true,"transport":"relay","reason":reason})))
    })
    .await
}

pub async fn delete_transfer(
    State(app): State<App>,
    Path(token): Path<String>,
    Query(q): Query<KeyQuery>,
) -> Reply {
    let id = app
        .with_transfer(token, move |s, _, t| {
            if q.key != t.sender {
                return Err(err(StatusCode::FORBIDDEN, "仅发送方可取消"));
            }
            s.remove(&t.id)?;
            Ok(t.id)
        })
        .await?;
    app.rooms.close(&id);
    Ok(Json(json!({"ok":true})))
}
