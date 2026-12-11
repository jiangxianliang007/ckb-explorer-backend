//! Nginx shadow diff sidecar: receives mirrored request, forwards to Rails & Rust
//! concurrently, logs mismatches to diff.jsonl, always answers 204 immediately-ish.
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::any,
    Router,
};
use parity::{compare, CapturedResponse};
use std::sync::Arc;

#[derive(Clone)]
struct Side {
    rails: String,
    rust: String,
    client: reqwest::Client,
}

async fn fetch(
    client: &reqwest::Client,
    base: &str,
    method: reqwest::Method,
    path: &str,
    headers: &HeaderMap,
    body: Bytes,
) -> Option<CapturedResponse> {
    let mut req = client.request(method, format!("{base}{path}"));
    for (k, v) in headers.iter() {
        if k != "host" {
            req = req.header(k.as_str(), v);
        }
    }
    if !body.is_empty() {
        req = req.body(body.to_vec());
    }
    let resp = req.send().await.ok()?;
    let h = |n: &str| {
        resp.headers()
            .get(n)
            .map(|v| v.to_str().unwrap_or("").to_string())
            .unwrap_or_default()
    };
    let (s, ct, cc, cd) = (
        resp.status().as_u16(),
        h("content-type"),
        h("cache-control"),
        h("content-disposition"),
    );
    Some(CapturedResponse {
        status: s,
        content_type: ct,
        cache_control: cc,
        content_disposition: cd,
        body: resp.bytes().await.ok()?.to_vec(),
    })
}

async fn handle(
    State(side): State<Arc<Side>>,
    method: axum::http::Method,
    path: axum::extract::Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let uri = format!("/{}", path.0);
    let m = reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET);
    let side2 = side.clone();
    tokio::spawn(async move {
        let (a, b) = tokio::join!(
            fetch(
                &side2.client,
                &side2.rails,
                m.clone(),
                &uri,
                &headers,
                body.clone()
            ),
            fetch(&side2.client, &side2.rust, m, &uri, &headers, body),
        );
        if let (Some(a), Some(b)) = (a, b) {
            let diffs = compare(&a, &b);
            if !diffs.is_empty() {
                let line = serde_json::json!({"path": uri, "diffs": diffs}).to_string();
                if let Ok(mut f) = tokio::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open("diff.jsonl")
                    .await
                {
                    use tokio::io::AsyncWriteExt;
                    let _ = f
                        .write_all(
                            format!(
                                "{line}
"
                            )
                            .as_bytes(),
                        )
                        .await;
                }
                eprintln!("DIFF {uri}: {diffs:?}");
            }
        }
    });
    StatusCode::NO_CONTENT
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str, d: &str| {
        args.windows(2)
            .find(|w| w[0] == k)
            .map(|w| w[1].clone())
            .unwrap_or_else(|| d.into())
    };
    let side = Arc::new(Side {
        rails: get("--rails", "http://127.0.0.1:3000"),
        rust: get("--rust", "http://127.0.0.1:3001"),
        client: reqwest::Client::new(),
    });
    let port: u16 = get("--port", "4000").parse().unwrap_or(4000);
    let app = Router::new().route("/*path", any(handle)).with_state(side);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
