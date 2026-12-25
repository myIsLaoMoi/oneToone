use crate::{ApiResult, App, KeyQuery, err, internal};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use rusqlite::{OptionalExtension, params};
use std::{
    fs::File,
    io::{ErrorKind, Seek, SeekFrom},
};
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;

pub async fn serve(
    State(app): State<App>,
    Path((token, idx)): Path<(String, i64)>,
    Query(q): Query<KeyQuery>,
    method: Method,
    headers: HeaderMap,
) -> ApiResult<Response> {
    app.with_transfer(token, move |s, _, t| {
        t.either(&q.key)?;
        let (name, mime, status, declared): (String, String, String, u64) =
            s.db.query_row(
                "SELECT name,mime,status,size FROM file WHERE transfer_id=? AND idx=?",
                params![t.id, idx],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or_else(|| err(StatusCode::NOT_FOUND, "文件不存在"))?;
        let path = s.part(&t.id, idx);
        let response = Response::builder().header(header::ACCEPT_RANGES, "bytes");
        if method == Method::HEAD {
            let size = if path.try_exists()? {
                path.metadata()?.len()
            } else {
                0
            };
            return response
                .header(header::CONTENT_LENGTH, size)
                .body(Body::empty())
                .map_err(internal);
        }
        if status != "uploaded" && declared != 0 {
            return Err(err(StatusCode::CONFLICT, "文件尚未上传完成"));
        }
        let mut file = File::open(path).map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                err(StatusCode::GONE, "文件已被清理")
            } else {
                internal(e)
            }
        })?;
        let size = file.metadata()?.len();
        if size != declared {
            return Err(err(StatusCode::CONFLICT, "文件尚未上传完成"));
        }
        let mut response = response.header(header::CONTENT_DISPOSITION, content_disposition(&name));
        let mut length = size;
        if let Some(range) = headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .filter(|r| r.starts_with("bytes="))
        {
            let Some((start, end)) = parse_range(range, size) else {
                return response
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                    .body(Body::empty())
                    .map_err(internal);
            };
            file.seek(SeekFrom::Start(start))?;
            length = end - start + 1;
            response = response
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
        }
        let content_type = HeaderValue::from_str(&mime)
            .ok()
            .filter(|_| !mime.is_empty())
            .unwrap_or_else(|| {
                HeaderValue::from_str(
                    mime_guess::from_path(&name)
                        .first_or_octet_stream()
                        .essence_str(),
                )
                .unwrap()
            });
        let reader = tokio::fs::File::from_std(file).take(length);
        response
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CONTENT_LENGTH, length)
            .body(Body::from_stream(ReaderStream::with_capacity(
                reader,
                64 * 1024,
            )))
            .map_err(internal)
    })
    .await
}
fn parse_range(h: &str, size: u64) -> Option<(u64, u64)> {
    let s = h.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = s.split_once('-')?;
    if a.is_empty() {
        let n = b.parse::<u64>().ok()?;
        if n == 0 {
            return None;
        }
        return Some((size.saturating_sub(n), size.checked_sub(1)?));
    }
    let start = a.parse::<u64>().ok()?;
    let end = if b.is_empty() {
        size.checked_sub(1)?
    } else {
        b.parse::<u64>().ok()?
    };
    if start >= size || end < start {
        return None;
    }
    Some((start, end.min(size - 1)))
}
fn content_disposition(name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_control() {
                c
            } else {
                '?'
            }
        })
        .collect::<String>()
        .replace('"', "'");
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_ranges_match_http_semantics() {
        assert_eq!(parse_range("bytes=2-5", 10), Some((2, 5)));
        assert_eq!(parse_range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(parse_range("bytes=4-", 10), Some((4, 9)));
        assert_eq!(parse_range("bytes=10-", 10), None);
    }
    #[test]
    fn disposition_preserves_utf8_filename() {
        let value = content_disposition("报告 a.txt");
        assert!(value.contains("filename*=UTF-8''%E6%8A%A5%E5%91%8A%20a.txt"));
    }
}
