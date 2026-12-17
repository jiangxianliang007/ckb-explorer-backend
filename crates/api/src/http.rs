use axum::{
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use ckb_explorer_core::error::{error_body, ApiError};
use serde_json::{Map, Value};
use std::collections::HashMap;

pub type Q = HashMap<String, String>;

pub const JSON_API_CONTENT_TYPE: &str = "application/vnd.api+json; charset=utf-8";

pub fn err(err: ApiError) -> Response {
    let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut resp = (status, Json(error_body(&err))).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(JSON_API_CONTENT_TYPE),
    );
    resp
}
pub fn err_empty_404() -> Response {
    (StatusCode::NOT_FOUND, "").into_response()
}
pub fn json(v: Value) -> Response {
    let mut resp = Json(v).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(JSON_API_CONTENT_TYPE),
    );
    resp
}
pub fn json_serialize<T: serde::Serialize>(v: &T) -> Response {
    let body = serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = (StatusCode::OK, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(JSON_API_CONTENT_TYPE),
    );
    resp
}
pub fn json_status(status: StatusCode, v: Value) -> Response {
    let mut resp = (status, Json(v)).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(JSON_API_CONTENT_TYPE),
    );
    resp
}
pub fn with_cache_control(mut resp: Response, cc: &str) -> Response {
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        cc.parse().unwrap_or_else(|_| "public".parse().unwrap()),
    );
    resp
}
pub fn etag_resp(v: Value, etag_src: &str) -> Response {
    // Weak ETag from a stable hash of the source string (legacy uses stale?/ETag).
    let mut h: u64 = 0xcbf29ce484222325;
    for b in etag_src.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let mut resp = json(v);
    resp.headers_mut()
        .insert(header::ETAG, format!("W/\"{h:x}\"").parse().unwrap());
    resp
}

/// V1 JSON:API single/list envelopes (fast_jsonapi shape).
pub fn v1_data(id: &Value, typ: &str, attrs: Value) -> Value {
    serde_json::json!({ "data": { "id": id, "type": typ, "attributes": attrs } })
}
pub fn v1_list(items: Vec<(Value, Value)>, typ: &str, meta: Value) -> Value {
    serde_json::json!({ "data": items.into_iter().map(|(id, attrs)| serde_json::json!({"id": id, "type": typ, "attributes": attrs})).collect::<Vec<_>>(), "meta": meta })
}
pub fn v1_list_no_meta(items: Vec<(Value, Value)>, typ: &str) -> Value {
    serde_json::json!({ "data": items.into_iter().map(|(id, attrs)| serde_json::json!({"id": id, "type": typ, "attributes": attrs})).collect::<Vec<_>>() })
}

/// V2 response helpers
pub fn v2_list(items: Vec<Value>, total: i64, page_size: i64) -> Value {
    serde_json::json!({ "data": items, "meta": { "total": total, "page_size": page_size } })
}
pub fn v2_data(v: Value) -> Value {
    serde_json::json!({ "data": v })
}

pub const MAX_PAGE: i64 = 10_000_000;

pub fn pagination(q: &Q) -> Result<(i64, i64), ApiError> {
    let page: i64 = q
        .get("page")
        .map(|x| x.parse())
        .transpose()
        .map_err(|_| {
            ApiError::new(
                "Page Param Invalid",
                "Params page should be a integer",
                1007,
                400,
            )
        })?
        .unwrap_or(1);
    let per: i64 = q
        .get("page_size")
        .or_else(|| q.get("per_page"))
        .map(|x| x.parse())
        .transpose()
        .map_err(|_| {
            ApiError::new(
                "Page Size Param Invalid",
                "Params page size should be a integer",
                1008,
                400,
            )
        })?
        .unwrap_or(10);
    if !(1..=MAX_PAGE).contains(&page) {
        return Err(ApiError::new(
            "Page Param Invalid",
            "Params page should be a integer",
            1007,
            400,
        ));
    }
    if per < 1 {
        return Err(ApiError::new(
            "Page Size Param Invalid",
            "Params page size should be a integer",
            1008,
            400,
        ));
    }
    // Rails Kaminari clamps page_size > 100 via max_paginates_per instead of returning 400.
    let per = per.min(100);
    Ok((page, per))
}

pub fn meta_v1(page: i64, per: i64, total: i64) -> Value {
    ckb_explorer_core::helpers::pagination_meta(page, per, total, "")
}

pub fn get_str(m: &Map<String, Value>, k: &str) -> String {
    match m.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}
pub fn get_i64(m: &Map<String, Value>, k: &str) -> i64 {
    match m.get(k) {
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        _ => 0,
    }
}
pub fn str_map(attrs: Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    let mut out = attrs;
    for k in keys {
        if let Some(v) = out.get(*k).cloned() {
            let s = match &v {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            out.insert((*k).into(), Value::String(s));
        }
    }
    out
}
pub fn lit(v: &str) -> String {
    format!("'{}'", v.replace('\'', "''"))
}
pub fn num_lit(v: &str) -> Option<i64> {
    v.parse().ok()
}

pub fn csv_response(filename: &str, header: &[&str], rows: Vec<Vec<String>>) -> Response {
    let mut wtr = csv::Writer::from_writer(Vec::new());
    let _ = wtr.write_record(header);
    for r in rows {
        let _ = wtr.write_record(&r);
    }
    let bytes = wtr.into_inner().unwrap_or_default();
    let mut resp = (StatusCode::OK, bytes).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        "text/csv; charset=utf-8; header=present".parse().unwrap(),
    );
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        format!("attachment;filename={filename}").parse().unwrap(),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pagination_enforces_max_page() {
        let mut q = Q::new();
        q.insert("page".into(), MAX_PAGE.to_string());
        assert_eq!(pagination(&q).unwrap(), (MAX_PAGE, 10));

        q.insert("page".into(), (MAX_PAGE + 1).to_string());
        let err = pagination(&q).unwrap_err();
        assert_eq!(err.code, 1007);
        assert_eq!(err.status, 400);

        q.insert("page".into(), i64::MAX.to_string());
        let err = pagination(&q).unwrap_err();
        assert_eq!(err.code, 1007);
    }
}
