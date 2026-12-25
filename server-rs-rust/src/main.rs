mod config;
mod download;
mod signaling;
mod store;
mod transfers;

use axum::{
    Json, Router,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use config::{Config, number};
use serde_json::json;
use std::{
    env,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use store::{Store, Transfer};
use tokio::sync::{Mutex, Semaphore};
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    services::ServeDir,
    set_header::SetResponseHeaderLayer,
};
use transfers::*;

#[derive(Debug)]
struct ApiError(StatusCode, String);
type ApiResult<T> = Result<T, ApiError>;
fn err(status: StatusCode, detail: impl Into<String>) -> ApiError {
    ApiError(status, detail.into())
}
fn internal(e: impl std::fmt::Display) -> ApiError {
    tracing::error!("{e}");
    err(StatusCode::INTERNAL_SERVER_ERROR, "服务器内部错误")
}
impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        internal(e)
    }
}
impl From<std::io::Error> for ApiError {
    fn from(e: std::io::Error) -> Self {
        internal(e)
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"detail":self.1}))).into_response()
    }
}

#[derive(Clone)]
struct App {
    cfg: Arc<Config>,
    store: Arc<Mutex<Store>>,
    attempts: Arc<Mutex<Attempts>>,
    rooms: signaling::Rooms,
    uploads: Arc<Semaphore>,
}

impl App {
    fn open(cfg: Config) -> ApiResult<Self> {
        assert!(
            cfg.cleanup > 0 && cfg.relay_chunk > 0 && cfg.p2p_chunk > 0,
            "cleanup interval and chunk sizes must be positive"
        );
        Ok(Self {
            store: Arc::new(Mutex::new(Store::open(&cfg)?)),
            cfg: Arc::new(cfg),
            attempts: Arc::default(),
            rooms: Default::default(),
            uploads: Arc::new(Semaphore::new(4)),
        })
    }

    // Queue callers asynchronously. Only the owner runs blocking SQLite and disk operations.
    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Store, &Config) -> ApiResult<T> + Send + 'static,
    ) -> ApiResult<T> {
        let mut store = self.store.clone().lock_owned().await;
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || f(&mut store, &cfg))
            .await
            .map_err(internal)?
    }

    async fn with_transfer<T: Send + 'static>(
        &self,
        token: String,
        f: impl FnOnce(&mut Store, &Config, Transfer) -> ApiResult<T> + Send + 'static,
    ) -> ApiResult<T> {
        self.run(move |s, cfg| {
            let t = s.lookup(&token)?;
            f(s, cfg, t)
        })
        .await
    }

    async fn cleanup(&self) -> ApiResult<()> {
        let expired = self.run(|s, _| s.cleanup()).await?;
        for id in expired {
            self.rooms.close(&id);
        }
        Ok(())
    }
}

fn router(app: App) -> Router {
    let cfg = app.cfg.clone();
    let origins = if cfg.cors.iter().any(|s| s == "*") {
        AllowOrigin::any()
    } else {
        AllowOrigin::list(
            cfg.cors
                .iter()
                .map(|s| s.parse::<HeaderValue>().expect("invalid CORS_ORIGINS")),
        )
    };
    let cors = CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::DELETE,
            axum::http::Method::HEAD,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers([header::CONTENT_TYPE, header::RANGE])
        .expose_headers([
            header::CONTENT_RANGE,
            header::ACCEPT_RANGES,
            header::CONTENT_DISPOSITION,
        ]);
    let api = Router::new()
        .route("/api/config", get(config))
        .route("/api/transfers", post(create))
        .route("/api/transfers/join", post(join))
        .route(
            "/api/transfers/{token}",
            get(get_transfer).delete(delete_transfer),
        )
        .route("/api/transfers/{token}/chunk", post(upload))
        .route("/api/transfers/{token}/progress", post(progress))
        .route("/api/transfers/{token}/verify", post(verify))
        .route("/api/transfers/{token}/switch-relay", post(relay))
        .route("/d/{token}/{idx}", get(download::serve))
        .route("/ws/{token}", get(signaling::connect))
        .with_state(app);
    let api = if cfg.web.is_dir() {
        api.fallback_service(ServeDir::new(&cfg.web))
    } else {
        api
    };
    api.layer(cors)
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("DENY"),
        ))
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let addr: IpAddr = env::var("HOST")
        .unwrap_or_else(|_| "0.0.0.0".into())
        .parse()
        .expect("invalid HOST");
    let listener = tokio::net::TcpListener::bind((addr, number("PORT", 8791u16))).await?;
    let app = App::open(Config::load()).expect("initialize storage");
    let cleaner = app.clone();
    cleaner.cleanup().await.expect("initial cleanup");
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(cleaner.cfg.cleanup)).await;
            if let Err(e) = cleaner.cleanup().await {
                tracing::error!("cleanup failed: {e:?}");
            }
        }
    });
    tracing::info!("listening on {}", listener.local_addr()?);
    axum::serve(
        listener,
        router(app).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
}

#[cfg(test)]
mod tests;
