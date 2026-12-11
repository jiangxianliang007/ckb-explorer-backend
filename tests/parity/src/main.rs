//! parity-diff: replay case lines (METHOD PATH) against Rails & Rust, report diffs.
//! Usage: parity-diff --rails http://127.0.0.1:3000 --rust http://127.0.0.1:3001 --cases cases.txt [--headers k=v,k=v]
use parity::{compare, CapturedResponse};
use std::collections::HashMap;

async fn fetch(
    client: &reqwest::Client,
    base: &str,
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    body: Option<Vec<u8>>,
) -> anyhow::Result<CapturedResponse> {
    let mut req = match method {
        "POST" => client.post(format!("{base}{path}")),
        "PUT" => client.put(format!("{base}{path}")),
        _ => client.get(format!("{base}{path}")),
    };
    for (k, v) in headers {
        req = req.header(k, v);
    }
    if let Some(b) = body {
        req = req.body(b);
    }
    let resp = req.send().await?;
    let status = resp.status().as_u16();
    let h = |n: &str| {
        resp.headers()
            .get(n)
            .map(|v| v.to_str().unwrap_or("").to_string())
            .unwrap_or_default()
    };
    let (ct, cc, cd) = (
        h("content-type"),
        h("cache-control"),
        h("content-disposition"),
    );
    Ok(CapturedResponse {
        status,
        content_type: ct,
        cache_control: cc,
        content_disposition: cd,
        body: resp.bytes().await?.to_vec(),
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let get = |k: &str| args.windows(2).find(|w| w[0] == k).map(|w| w[1].clone());
    let rails = get("--rails").unwrap_or_else(|| "http://127.0.0.1:3000".into());
    let rust = get("--rust").unwrap_or_else(|| "http://127.0.0.1:3001".into());
    let cases = get("--cases").unwrap_or_else(|| "cases.txt".into());
    let mut headers = HashMap::new();
    headers.insert("Content-Type".into(), "application/vnd.api+json".into());
    headers.insert("Accept".into(), "application/vnd.api+json".into());
    if let Some(h) = get("--headers") {
        for p in h.split(',') {
            if let Some((k, v)) = p.split_once('=') {
                headers.insert(k.trim().into(), v.trim().into());
            }
        }
    }
    let client = reqwest::Client::new();
    let text = std::fs::read_to_string(&cases)?;
    let (mut total, mut failed) = (0usize, 0usize);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.splitn(2, ' ');
        let method = it.next().unwrap_or("GET");
        let path = it.next().unwrap_or("/");
        total += 1;
        let a = fetch(&client, &rails, method, path, &headers, None).await?;
        let b = fetch(&client, &rust, method, path, &headers, None).await?;
        let mut diffs = compare(&a, &b);
        if !diffs.is_empty() {
            // one drift retry (block-boundary)
            let b2 = fetch(&client, &rust, method, path, &headers, None).await?;
            diffs = compare(&a, &b2);
        }
        if diffs.is_empty() {
            println!("OK {method} {path}");
        } else {
            failed += 1;
            println!("DIFF {method} {path}: {diffs:?}");
        }
    }
    println!("{total} cases, {failed} diffs");
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
