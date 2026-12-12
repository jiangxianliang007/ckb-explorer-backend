pub mod dbq;
pub mod http;
pub mod shaping;
pub mod state;
pub mod v1;
pub mod v2;

use axum::{
    http::{header, HeaderMap, Request},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use state::AppState;
use tower_http::cors::{Any, CorsLayer};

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

async fn homepage() -> Response {
    Json(serde_json::json!({"message": "Please read more API info at https://github.com/nervosnetwork/ckb-explorer/"})).into_response()
}
async fn routing_error() -> Response {
    (
        axum::http::StatusCode::NOT_FOUND,
        Json(serde_json::json!({"message": "Not Found"})),
    )
        .into_response()
}
fn static_text(body: &'static str, ct: &str) -> Response {
    let mut resp = Response::new(axum::body::Body::new(body.to_string()));
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, ct.parse().unwrap());
    resp
}

/// Shadow deployment log-only mode (SHADOW_LOG_WRITES=1): DB-writing endpoints are
/// recorded and short-circuited with 204 instead of executing, so mirrored write
/// traffic can be analysed for real usage without side effects on the shared DB.
fn is_db_write_route(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    let path = path.trim_end_matches('/');
    match *method {
        Method::POST => matches!(
            path,
            "/api/v2/portfolio/sessions" | "/api/v2/portfolio/addresses" | "/api/v2/fiber/peers"
        ),
        Method::PUT | Method::PATCH => {
            path == "/api/v2/portfolio/user"
                || path.starts_with("/api/v1/udts/")
                || path.starts_with("/api/v1/udt_verifications/")
        }
        _ => false,
    }
}

async fn shadow_write_log_only(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    if state.cfg.shadow_log_writes && is_db_write_route(req.method(), req.uri().path()) {
        tracing::warn!(
            target: "shadow_write",
            method = %req.method(),
            path = %req.uri().path(),
            content_length = ?req.headers().get(axum::http::header::CONTENT_LENGTH),
            "DB-writing request suppressed (shadow log-only mode)"
        );
        return (axum::http::StatusCode::NO_CONTENT, "").into_response();
    }
    next.run(req).await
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
        .layer(cors)
        .layer(middleware::from_fn_with_state(state.clone(), shadow_write_log_only))
        .with_state(state)
}

pub async fn serve() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let cfg = ckb_explorer_core::Config::default();
    let port = cfg.port;
    let state = AppState::from_config(cfg).await;
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    tracing::info!("ckb-explorer-rust api listening on {port}");
    axum::serve(listener, app).await?;
    Ok(())
}
