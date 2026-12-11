use serde_json::{Map, Value};

/// bytea -> "0x<hex>" (legacy hash rendering); None -> null
pub fn bytea_hex(bytes: Option<&[u8]>) -> Value {
    match bytes {
        Some(b) => Value::String(format!("0x{}", hex::encode(b))),
        None => Value::Null,
    }
}

pub fn s(v: impl ToString) -> Value {
    Value::String(v.to_string())
}

#[derive(Debug, Clone, Copy)]
pub struct Pagination {
    pub page: i64,
    pub per_page: i64,
}

pub fn parse_pagination(q: &Map<String, Value>) -> Result<Pagination, String> {
    let page = q
        .get("page")
        .and_then(|v| v.as_str())
        .and_then(|x| x.parse().ok())
        .unwrap_or(1);
    let per_page = q
        .get("page_size")
        .or_else(|| q.get("per_page"))
        .and_then(|v| v.as_str())
        .and_then(|x| x.parse().ok())
        .unwrap_or(25);
    if page < 1 {
        return Err("page must be greater than 0".into());
    }
    if !(1..=100).contains(&per_page) {
        return Err("page_size must be between 1 and 100".into());
    }
    Ok(Pagination { page, per_page })
}

/// v1 Pagy/Kaminari-style meta used by legacy controllers (subset).
pub fn pagination_meta(page: i64, per_page: i64, total: i64, _base: &str) -> Value {
    let pages = if per_page == 0 {
        0
    } else {
        (total + per_page - 1) / per_page
    };
    serde_json::json!({
        "total": total, "page": page, "page_size": per_page,
        "total_pages": pages, "is_first_page": page <= 1, "is_last_page": page >= pages,
        "prev_page": if page > 1 { serde_json::json!(page - 1) } else { Value::Null },
        "next_page": if page < pages { serde_json::json!(page + 1) } else { Value::Null },
    })
}

/// Sort alias mapping replicated from legacy blocks controller etc.
pub fn sort_alias(field: &str) -> &str {
    match field {
        "height" => "number",
        "transactions" => "ckb_transactions_count",
        other => other,
    }
}

pub fn parse_sort(sort: &str, allowed: &[&str]) -> Option<(String, bool)> {
    let mut it = sort.splitn(2, '.');
    let field = sort_alias(it.next()?);
    if !allowed.contains(&field) {
        return None;
    }
    let asc = matches!(it.next(), None | Some("asc"));
    Some((field.to_string(), asc))
}
