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
