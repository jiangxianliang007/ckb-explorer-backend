//! Nginx shadow diff sidecar: receives mirrored request, forwards to Rails & Rust
//! concurrently, logs mismatches to diff.jsonl, always answers 204 immediately-ish.
//! DB-writing requests are never replayed: they are only logged (write_only lines
//! in diff.jsonl) so shadow deployment needs no write-path exclusions in Nginx.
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

/// DB-writing endpoints: mirrored copies are logged only, never replayed to
/// Rails or Rust, so they cannot cause duplicate side effects (writes/emails).
fn is_write_route(method: &str, path: &str) -> bool {
    let path = path.trim_end_matches('/');
    match method {
        "POST" => matches!(
            path,
            "/api/v2/portfolio/sessions" | "/api/v2/portfolio/addresses" | "/api/v2/fiber/peers"
        ),
        "PUT" | "PATCH" => {
            path == "/api/v2/portfolio/user"
                || path.starts_with("/api/v1/udts/")
                || path.starts_with("/api/v1/udt_verifications/")
        }
        _ => false,
    }
}

async fn append_diff_line(line: &str) {
    if let Ok(mut f) = tokio::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open("diff.jsonl")
        .await
    {
        use tokio::io::AsyncWriteExt;
        let _ = f.write_all(format!("{line}\n").as_bytes()).await;
    }
}

async fn handle(
    State(side): State<Arc<Side>>,
    method: axum::http::Method,
    path: axum::extract::Path<String>,
    full_uri: axum::http::Uri,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let req_path = full_uri.path().to_string();
    let _ = &path;
    if is_write_route(method.as_str(), &req_path) {
        let line =
            serde_json::json!({"path": req_path, "method": method.as_str(), "write_only": true})
                .to_string();
        append_diff_line(&line).await;
        eprintln!(
            "WRITE-ONLY {} {} (skipped replay)",
            method.as_str(),
            req_path
        );
        return StatusCode::NO_CONTENT;
    }
    let uri = full_uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or(req_path);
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
    let app = Router::new()
        .route("/{*path}", any(handle))
        .with_state(side);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_write_route;
    #[test]
    fn write_routes_classified() {
        assert!(is_write_route("POST", "/api/v2/portfolio/sessions"));
        assert!(is_write_route("POST", "/api/v2/portfolio/addresses"));
        assert!(is_write_route("POST", "/api/v2/fiber/peers"));
        assert!(is_write_route("PUT", "/api/v2/portfolio/user"));
        assert!(is_write_route("PATCH", "/api/v1/udts/0xabc"));
        assert!(is_write_route("PUT", "/api/v1/udt_verifications/0xabc"));
        assert!(is_write_route("PUT", "/api/v1/udt_verifications/0xabc/"));
    }
    #[test]
    fn read_routes_not_classified() {
        assert!(!is_write_route("GET", "/api/v1/udts/0xabc"));
        assert!(!is_write_route("GET", "/api/v1/udts/download_csv"));
        assert!(!is_write_route("POST", "/api/v1/transactions/query"));
        assert!(!is_write_route("POST", "/api/v2/das_accounts"));
        assert!(!is_write_route("POST", "/api/v2/bitcoin_transactions"));
        assert!(!is_write_route("GET", "/api/v2/fiber/peers"));
        assert!(!is_write_route("DELETE", "/api/v1/udts/0xabc"));
    }
}
