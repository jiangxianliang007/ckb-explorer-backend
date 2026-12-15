pub mod dbq;
pub mod http;
pub mod shaping;
pub mod state;
pub mod v1;
pub mod v2;

use axum::{
    http::{header, HeaderMap, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::Response,
    routing::get,
    Router,
};
use state::AppState;
use std::time::Instant;
use tower_http::cors::{Any, CorsLayer};
use tracing_subscriber::EnvFilter;

async fn v1_header_check(req: Request<axum::body::Body>, next: Next) -> Response {
    let headers: &HeaderMap = req.headers();
    let ct_ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        == Some("application/vnd.api+json");
    if !ct_ok {
        return http::err(ckb_explorer_core::error::ApiError::invalid_content_type());
    }
    let acc_ok = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok())
        == Some("application/vnd.api+json");
    if !acc_ok {
        return http::err(ckb_explorer_core::error::ApiError::invalid_accept());
    }
    next.run(req).await
}

/// Apply Rails-compatible default `Cache-Control` headers when a handler did not
/// explicitly set one (`max-age=0, private, must-revalidate` for 2xx/304; `no-cache` for 4xx/5xx).
async fn default_cache_control(req: Request<axum::body::Body>, next: Next) -> Response {
    let mut resp = next.run(req).await;
    if !resp.headers().contains_key(header::CACHE_CONTROL) {
        let status = resp.status();
        if (status.is_success() && status != StatusCode::NO_CONTENT)
            || status == StatusCode::NOT_MODIFIED
        {
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("max-age=0, private, must-revalidate"),
            );
        } else if status.is_client_error() || status.is_server_error() {
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        }
    }
    resp
}

/// Structured HTTP access log middleware recording method, path, status, and latency_ms.
async fn access_log(req: Request<axum::body::Body>, next: Next) -> Response {
    let method = req.method().clone();
    let path = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());
    let start = Instant::now();
    let resp = next.run(req).await;
    let status = resp.status().as_u16();
    let latency_ms = start.elapsed().as_millis() as u64;
    if status >= 500 {
        tracing::error!(
            target: "http_access",
            method = %method,
            path = %path,
            status,
            latency_ms,
            "http request"
        );
    } else {
        tracing::info!(
            target: "http_access",
            method = %method,
            path = %path,
            status,
            latency_ms,
            "http request"
        );
    }
    resp
}

async fn homepage() -> Response {
    http::json(serde_json::json!({"message": "Please read more API info at https://github.com/nervosnetwork/ckb-explorer/"}))
}
async fn routing_error() -> Response {
    http::json_status(
        StatusCode::NOT_FOUND,
        serde_json::json!({"message": "Not Found"}),
    )
}
fn static_text(body: &'static str, ct: &str) -> Response {
    let mut resp = Response::new(axum::body::Body::new(body.to_string()));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, ct.parse().unwrap());
    resp
}

pub fn build_router(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin([
            "https://explorer.nervos.org".parse().unwrap(),
            "https://pudge.explorer.nervos.org".parse().unwrap(),
            "http://localhost:3000".parse().unwrap(),
        ])
        .allow_methods(Any)
        .allow_headers(Any);
    Router::new()
        .route("/", get(homepage))
        .route("/api_doc.html", get(|| async { static_text("<meta http-equiv=\"refresh\" content=\"0; url=https://onnhbgvkmy.apifox.cn/\">\n", "text/html; charset=utf-8") }))
        .route("/robots.txt", get(|| async { static_text("# See http://www.robotstxt.org/robotstxt.html for documentation on how to use the robots.txt file\n", "text/plain; charset=utf-8") }))
        .route("/maintenance.json", get(|| async { static_text("{\"error\":\"Service Unavailable\",\"message\":{{ reason }}}", "application/json") }))
        .nest("/api/v1", v1::v1_router().layer(middleware::from_fn(v1_header_check)).merge(v1::v1_skip_router()))
        .nest("/api/v2", v2::v2_router())
        .fallback(routing_error)
        .layer(middleware::from_fn(default_cache_control))
        .layer(middleware::from_fn(access_log))
        .layer(cors)
        .with_state(state)
}

/// Redact credentials from a connection URL for safe startup logging.
fn redact_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let rest = &url[scheme_end + 3..];
    if let Some(at) = rest.rfind('@') {
        format!("{}://***@{}", &url[..scheme_end], &rest[at + 1..])
    } else {
        url.to_string()
    }
}

/// Initialize structured tracing: defaults to JSON format with ANSI colors disabled
/// (ideal for OpenObserve / log collectors). Set `LOG_FORMAT=text` for plain text logs
/// and `LOG_ANSI=true` to re-enable ANSI colors in text mode.
fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx::query=warn"));
    let format = std::env::var("LOG_FORMAT").unwrap_or_else(|_| "json".to_string());
    let ansi = std::env::var("LOG_ANSI")
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);

    if format.eq_ignore_ascii_case("text") {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(ansi)
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .json()
            .with_current_span(false)
            .try_init();
    }
}

pub async fn serve() -> anyhow::Result<()> {
    init_tracing();
    let cfg = ckb_explorer_core::Config::default();
    let port = cfg.port;
    let net_mode = cfg.net_mode.clone();
    let settings_files = cfg.loaded_settings_files.clone();
    let db_configured = cfg.database_url.is_some();
    let db_target = cfg
        .database_url
        .as_deref()
        .map(redact_url)
        .unwrap_or_else(|| "none".to_string());
    let redis_target = cfg
        .redis_url
        .as_deref()
        .map(redact_url)
        .unwrap_or_else(|| "none".to_string());
    let db_max_connections = cfg.db_max_connections;
    let db_statement_timeout_ms = cfg.db_statement_timeout_ms;

    tracing::info!(
        net_mode = %net_mode,
        settings_files = ?settings_files,
        settings_loaded = !settings_files.is_empty(),
        db_target = %db_target,
        db_max_connections,
        db_statement_timeout_ms,
        redis_target = %redis_target,
        "starting ckb-explorer-rust api"
    );
    if settings_files.is_empty() {
        tracing::warn!(
            net_mode = %net_mode,
            "no legacy settings YAML files were found; using built-in defaults"
        );
    }

    let state = match AppState::from_config(cfg).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(
                error = %e,
                redis_target = %redis_target,
                "startup failed while initializing application state"
            );
            return Err(e);
        }
    };

    let db_status = if state.pool.is_some() {
        "connected"
    } else if db_configured {
        "failed"
    } else {
        "not_configured"
    };
    tracing::info!(
        db_status,
        redis_status = "connected",
        "dependencies initialized"
    );

    let app = build_router(state);
    let listen_addr = format!("0.0.0.0:{port}");
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    tracing::info!(
        net_mode = %net_mode,
        listen_addr = %listen_addr,
        db_status,
        redis_status = "connected",
        "ckb-explorer-rust api listening"
    );
    axum::serve(listener, app).await?;
    Ok(())
}
