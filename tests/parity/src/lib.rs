//! Parity comparison: strict status/header/JSON-type/CSV comparison between Rails and Rust.
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct CapturedResponse {
    pub status: u16,
    pub content_type: String,
    pub cache_control: String,
    pub content_disposition: String,
    pub body: Vec<u8>,
}

pub fn compare(rails: &CapturedResponse, rust: &CapturedResponse) -> Vec<String> {
    let mut diffs = Vec::new();
    if rails.status != rust.status {
        diffs.push(format!(
            "status: rails={} rust={}",
            rails.status, rust.status
        ));
    }
    if !rails.content_type.is_empty() && rails.content_type != rust.content_type {
        diffs.push(format!(
            "content-type: rails={:?} rust={:?}",
            rails.content_type, rust.content_type
        ));
    }
    if !rails.cache_control.is_empty() && rails.cache_control != rust.cache_control {
        diffs.push(format!(
            "cache-control: rails={:?} rust={:?}",
            rails.cache_control, rust.cache_control
        ));
    }
    if !rails.content_disposition.is_empty()
        && rails.content_disposition != rust.content_disposition
    {
        diffs.push(format!(
            "content-disposition: rails={:?} rust={:?}",
            rails.content_disposition, rust.content_disposition
        ));
    }
    let is_csv = rails.content_type.contains("csv") || rust.content_type.contains("csv");
    if is_csv {
        if rails.body != rust.body {
            diffs.push("body(csv): bytes differ".into());
        }
    } else if let (Ok(a), Ok(b)) = (
        serde_json::from_slice::<Value>(&rails.body),
        serde_json::from_slice::<Value>(&rust.body),
    ) {
        diff_json(&a, &b, "$", &mut diffs);
    } else if rails.body != rust.body {
        diffs.push("body: bytes differ".into());
    }
    diffs
}

/// Strict JSON compare: Value equality is type-sensitive ("123" != 123).
pub fn diff_json(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
    if out.len() > 50 {
        return;
    }
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys() {
                match y.get(k) {
                    Some(v2) => diff_json(&x[k], v2, &format!("{path}.{k}"), out),
                    None => out.push(format!("{path}.{k}: missing in rust")),
                }
            }
            for k in y.keys() {
                if !x.contains_key(k) {
                    out.push(format!("{path}.{k}: extra in rust"));
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                out.push(format!(
                    "{path}: array len rails={} rust={}",
                    x.len(),
                    y.len()
                ));
            }
            for (i, (u, v)) in x.iter().zip(y.iter()).enumerate() {
                diff_json(u, v, &format!("{path}[{i}]"), out);
            }
        }
        _ => {
            if a != b {
                out.push(format!("{path}: rails={a} rust={b}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn resp(status: u16, ct: &str, body: &str) -> CapturedResponse {
        CapturedResponse {
            status,
            content_type: ct.into(),
            cache_control: String::new(),
            content_disposition: String::new(),
            body: body.as_bytes().to_vec(),
        }
    }
    #[test]
    fn identical_json_passes() {
        assert!(compare(
            &resp(200, "application/json", "{\"a\":\"1\"}"),
            &resp(200, "application/json", "{\"a\":\"1\"}")
        )
        .is_empty());
    }
    #[test]
    fn string_vs_number_is_diff() {
        assert!(!compare(
            &resp(200, "application/json", "{\"a\":\"1\"}"),
            &resp(200, "application/json", "{\"a\":1}")
        )
        .is_empty());
    }
    #[test]
    fn status_diff_detected() {
        assert!(!compare(&resp(200, "x", "{}"), &resp(404, "x", "{}")).is_empty());
    }
    #[test]
    fn csv_bytes_detected() {
        assert!(!compare(
            &resp(200, "text/csv", "a,b\n1,2"),
            &resp(200, "text/csv", "a,b\n1,3")
        )
        .is_empty());
    }
}
