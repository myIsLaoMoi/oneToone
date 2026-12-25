use std::{env, path::PathBuf};
#[derive(Clone)]
pub struct Config {
    pub data: PathBuf,
    pub web: PathBuf,
    pub max_size: i64,
    pub max_files: usize,
    pub quota: u64,
    pub ttl: i64,
    pub retention: i64,
    pub cleanup: u64,
    pub min_limit: usize,
    pub hour_limit: usize,
    pub p2p_chunk: usize,
    pub relay_chunk: usize,
    pub p2p_timeout: usize,
    pub stun: Vec<String>,
    pub cors: Vec<String>,
}
impl Config {
    pub fn load() -> Self {
        let cwd = env::current_dir().expect("read current directory");
        let base = if cwd.ends_with("server-rs") {
            cwd.parent().unwrap()
        } else {
            &cwd
        };
        let list = |key: &str, default: &str| {
            env::var(key)
                .unwrap_or_else(|_| default.into())
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        };
        Self {
            data: env::var("DATA_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| base.join("server/data")),
            web: env::var("WEB_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| base.join("web/dist")),
            max_size: number("MAX_FILE_SIZE", 2 * 1024_i64.pow(3)),
            max_files: number("MAX_FILES", 20),
            quota: number("QUOTA_BYTES", 10 * 1024_u64.pow(3)),
            ttl: number("CODE_TTL_MIN", 30),
            retention: number("RETENTION_HOURS", 24),
            cleanup: number("CLEANUP_INTERVAL_SEC", 300),
            min_limit: number("JOIN_LIMIT_PER_MIN", 10),
            hour_limit: number("JOIN_LIMIT_PER_HOUR", 60),
            p2p_chunk: number("P2P_CHUNK_SIZE", 16 * 1024),
            relay_chunk: number("RELAY_CHUNK_SIZE", 4 * 1024 * 1024),
            p2p_timeout: number("P2P_TIMEOUT_MS", 8000),
            stun: list(
                "STUN_URLS",
                "stun:stun.l.google.com:19302,stun:stun.cloudflare.com:3478,stun:stun.qq.com:3478",
            ),
            cors: list(
                "CORS_ORIGINS",
                "http://localhost,https://localhost,capacitor://localhost",
            ),
        }
    }
}
pub fn number<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().parse().unwrap_or_else(|_| panic!("invalid {key}")))
        .unwrap_or(default)
}
