//! Nginx shadow diff sidecar: receives mirrored request, forwards to Rails & Rust
//! concurrently, emits structured JSON lines to stdout, and acknowledges mirrored requests.
//! DB-writing requests are never replayed: they are only logged (write_only lines)
//! so shadow deployment needs no write-path exclusions in Nginx.
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::any,
    Router,
};
use parity::{compare, CapturedResponse};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Default, Clone)]
struct WindowStats {
    total: u64,
    replayed: u64,
    matched: u64,
    diffed: u64,
    failed: u64,
    failed_rails: u64,
    failed_rust: u64,
    timeouts_rails: u64,
    timeouts_rust: u64,
    write_skipped: u64,
    rails_latency_sum_ms: u64,
    rails_latency_count: u64,
    rails_latency_max_ms: u64,
    rust_latency_sum_ms: u64,
    rust_latency_count: u64,
    rust_latency_max_ms: u64,
}

impl WindowStats {
    fn record_rails_latency(&mut self, ms: u64) {
        self.rails_latency_sum_ms = self.rails_latency_sum_ms.saturating_add(ms);
        self.rails_latency_count += 1;
        if ms > self.rails_latency_max_ms {
            self.rails_latency_max_ms = ms;
        }
    }

    fn record_rust_latency(&mut self, ms: u64) {
        self.rust_latency_sum_ms = self.rust_latency_sum_ms.saturating_add(ms);
        self.rust_latency_count += 1;
        if ms > self.rust_latency_max_ms {
            self.rust_latency_max_ms = ms;
        }
    }

    fn to_json(&self) -> serde_json::Value {
        let match_rate_pct = if self.replayed > 0 {
            ((self.matched as f64 / self.replayed as f64) * 10000.0).round() / 100.0
        } else {
            0.0
        };
        let rails_avg_ms = self
            .rails_latency_sum_ms
            .checked_div(self.rails_latency_count)
            .unwrap_or(0);
        let rust_avg_ms = self
            .rust_latency_sum_ms
            .checked_div(self.rust_latency_count)
            .unwrap_or(0);
        serde_json::json!({
            "total": self.total,
            "replayed": self.replayed,
            "matched": self.matched,
            "diffed": self.diffed,
            "failed": self.failed,
            "failed_rails": self.failed_rails,
            "failed_rust": self.failed_rust,
            "timeouts_rails": self.timeouts_rails,
            "timeouts_rust": self.timeouts_rust,
            "write_skipped": self.write_skipped,
            "match_rate_pct": match_rate_pct,
            "rails_avg_ms": rails_avg_ms,
            "rails_max_ms": self.rails_latency_max_ms,
            "rust_avg_ms": rust_avg_ms,
            "rust_max_ms": self.rust_latency_max_ms,
        })
    }
}

#[derive(Default)]
struct Metrics {
    window: WindowStats,
    cumulative: WindowStats,
}

impl Metrics {
    fn update(&mut self, f: impl Fn(&mut WindowStats)) {
        f(&mut self.window);
        f(&mut self.cumulative);
    }

    fn take_window_and_cumulative(&mut self) -> (WindowStats, WindowStats) {
        let w = std::mem::take(&mut self.window);
        let c = self.cumulative.clone();
        (w, c)
    }
}

#[derive(Clone)]
struct Side {
    rails: String,
    rust: String,
    client: reqwest::Client,
    metrics: Arc<Mutex<Metrics>>,
}

struct FetchError {
    timeout: bool,
    message: String,
    latency_ms: u64,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn fetch(
    client: &reqwest::Client,
    base: &str,
    method: reqwest::Method,
    path: &str,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<(CapturedResponse, u64), FetchError> {
    let start = Instant::now();
    let mut req = client.request(method, format!("{base}{path}"));
    for (k, v) in headers.iter() {
        if k != "host" {
            req = req.header(k.as_str(), v);
        }
    }
    if !body.is_empty() {
        req = req.body(body.to_vec());
    }
    let resp = req.send().await.map_err(|e| FetchError {
        timeout: e.is_timeout(),
        message: e.to_string(),
        latency_ms: start.elapsed().as_millis() as u64,
    })?;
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
    let body_bytes = resp.bytes().await.map_err(|e| FetchError {
        timeout: e.is_timeout(),
        message: format!("body read failed: {e}"),
        latency_ms: start.elapsed().as_millis() as u64,
    })?;
    let latency_ms = start.elapsed().as_millis() as u64;
    Ok((
        CapturedResponse {
            status: s,
            content_type: ct,
            cache_control: cc,
            content_disposition: cd,
            body: body_bytes.to_vec(),
        },
        latency_ms,
    ))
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
        if let Ok(mut m) = side.metrics.lock() {
            m.update(|s| {
                s.total += 1;
                s.write_skipped += 1;
            });
        }
        println!(
            "{}",
            serde_json::json!({
                "event": "write_skipped",
                "ts": now_unix_secs(),
                "path": req_path,
                "method": method.as_str(),
                "write_only": true,
            })
        );
        return StatusCode::NO_CONTENT;
    }
    let uri = full_uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or(req_path);
    let method_str = method.as_str().to_string();
    let m = reqwest::Method::from_bytes(method_str.as_bytes()).unwrap_or(reqwest::Method::GET);
    let side2 = side.clone();
    tokio::spawn(async move {
        let (rails_res, rust_res) = tokio::join!(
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

        let mut any_failed = false;
        if let Err(ref e) = rails_res {
            any_failed = true;
            println!(
                "{}",
                serde_json::json!({
                    "event": "replay_error",
                    "ts": now_unix_secs(),
                    "target": "rails",
                    "method": method_str,
                    "path": uri,
                    "timeout": e.timeout,
                    "latency_ms": e.latency_ms,
                    "error": e.message,
                })
            );
        }
        if let Err(ref e) = rust_res {
            any_failed = true;
            println!(
                "{}",
                serde_json::json!({
                    "event": "replay_error",
                    "ts": now_unix_secs(),
                    "target": "rust",
                    "method": method_str,
                    "path": uri,
                    "timeout": e.timeout,
                    "latency_ms": e.latency_ms,
                    "error": e.message,
                })
            );
        }

        if any_failed {
            if let Ok(mut guard) = side2.metrics.lock() {
                guard.update(|s| {
                    s.total += 1;
                    s.replayed += 1;
                    s.failed += 1;
                    match &rails_res {
                        Ok((_, ms)) => s.record_rails_latency(*ms),
                        Err(e) => {
                            s.failed_rails += 1;
                            if e.timeout {
                                s.timeouts_rails += 1;
                            }
                            s.record_rails_latency(e.latency_ms);
                        }
                    }
                    match &rust_res {
                        Ok((_, ms)) => s.record_rust_latency(*ms),
                        Err(e) => {
                            s.failed_rust += 1;
                            if e.timeout {
                                s.timeouts_rust += 1;
                            }
                            s.record_rust_latency(e.latency_ms);
                        }
                    }
                });
            }
            return;
        }

        if let (Ok((a, rails_ms)), Ok((b, rust_ms))) = (rails_res, rust_res) {
            let diffs = compare(&a, &b);
            let matched = diffs.is_empty();
            if let Ok(mut guard) = side2.metrics.lock() {
                guard.update(|s| {
                    s.total += 1;
                    s.replayed += 1;
                    if matched {
                        s.matched += 1;
                    } else {
                        s.diffed += 1;
                    }
                    s.record_rails_latency(rails_ms);
                    s.record_rust_latency(rust_ms);
                });
            }
            if !matched {
                println!(
                    "{}",
                    serde_json::json!({
                        "event": "diff",
                        "ts": now_unix_secs(),
                        "method": method_str,
                        "path": uri,
                        "rails_status": a.status,
                        "rust_status": b.status,
                        "rails_ms": rails_ms,
                        "rust_ms": rust_ms,
                        "diffs": diffs,
                    })
                );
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
    let rails = get("--rails", "http://127.0.0.1:3000");
    let rust = get("--rust", "http://127.0.0.1:3001");
    let bind = get("--bind", "127.0.0.1");
    let port: u16 = get("--port", "4000").parse().unwrap_or(4000);
    let timeout_ms: u64 = get("--timeout-ms", "15000")
        .parse()
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or(15_000);
    let summary_secs: u64 = get("--summary-secs", "60")
        .parse()
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or(60);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .build()?;
    let metrics = Arc::new(Mutex::new(Metrics::default()));

    let summary_metrics = metrics.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(summary_secs));
        ticker.tick().await; // skip immediate 0s tick
        loop {
            ticker.tick().await;
            let (win, cum) = match summary_metrics.lock() {
                Ok(mut guard) => guard.take_window_and_cumulative(),
                Err(_) => continue,
            };
            println!(
                "{}",
                serde_json::json!({
                    "event": "summary",
                    "ts": now_unix_secs(),
                    "window_secs": summary_secs,
                    "window": win.to_json(),
                    "cumulative": cum.to_json(),
                })
            );
        }
    });

    let side = Arc::new(Side {
        rails: rails.clone(),
        rust: rust.clone(),
        client,
        metrics,
    });
    let app = Router::new()
        .route("/{*path}", any(handle))
        .with_state(side);
    let listener = tokio::net::TcpListener::bind((bind.as_str(), port)).await?;
    println!(
        "{}",
        serde_json::json!({
            "event": "startup",
            "ts": now_unix_secs(),
            "listen": format!("{bind}:{port}"),
            "rails": rails,
            "rust": rust,
            "timeout_ms": timeout_ms,
            "summary_secs": summary_secs,
        })
    );
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{is_write_route, Metrics};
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
    #[test]
    fn metrics_window_resets_while_cumulative_persists() {
        let mut m = Metrics::default();
        m.update(|s| {
            s.total += 1;
            s.replayed += 1;
            s.matched += 1;
            s.record_rails_latency(10);
            s.record_rust_latency(20);
        });
        let (w1, c1) = m.take_window_and_cumulative();
        assert_eq!(w1.matched, 1);
        assert_eq!(c1.matched, 1);
        assert_eq!(w1.to_json()["match_rate_pct"], 100.0);
        assert_eq!(w1.to_json()["rails_avg_ms"], 10);
        assert_eq!(w1.to_json()["rust_avg_ms"], 20);
        let (w2, c2) = m.take_window_and_cumulative();
        assert_eq!(w2.matched, 0);
        assert_eq!(c2.matched, 1);
    }
}
