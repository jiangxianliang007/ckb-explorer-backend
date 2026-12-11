use crate::state::AppState;
use ckb_explorer_core::db;
use serde_json::{Map, Value};

pub async fn page_rows(
    s: &AppState,
    table: &str,
    order: &str,
    asc: bool,
    page: i64,
    per: i64,
    where_clause: &str,
) -> Result<(Vec<Map<String, Value>>, i64), sqlx::Error> {
    match &s.pool {
        Some(p) => db::page_table(p, table, order, asc, page, per, where_clause).await,
        None => Ok((vec![], 0)),
    }
}

pub async fn all(s: &AppState, sql: &str) -> Vec<Map<String, Value>> {
    match &s.pool {
        Some(p) => match db::list_rows(p, sql).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("sql failed: {e} :: {sql}");
                vec![]
            }
        },
        None => vec![],
    }
}

pub async fn one(s: &AppState, table: &str, col: &str, val: &str) -> Option<Map<String, Value>> {
    match &s.pool {
        Some(p) => db::one_where(p, table, col, val).await.ok().flatten(),
        None => None,
    }
}

pub async fn one_sql(s: &AppState, sql: &str) -> Option<Map<String, Value>> {
    all(s, sql).await.into_iter().next()
}

/// count(*) helper returning 0 without DB
pub async fn count_sql(s: &AppState, sql: &str) -> i64 {
    match &s.pool {
        Some(p) => sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(p)
            .await
            .unwrap_or(0),
        None => 0,
    }
}

pub fn row_id(m: &Map<String, Value>) -> Value {
    m.get("id").cloned().unwrap_or(Value::Null)
}

pub async fn all_bound(
    s: &AppState,
    sql: &str,
    params: &[ckb_explorer_core::db::Bound],
) -> Vec<Map<String, Value>> {
    match &s.pool {
        Some(p) => match db::list_bound(p, sql, params).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("sql failed: {e} :: {sql}");
                vec![]
            }
        },
        None => vec![],
    }
}
pub async fn one_bound(
    s: &AppState,
    sql: &str,
    params: &[ckb_explorer_core::db::Bound],
) -> Option<Map<String, Value>> {
    all_bound(s, sql, params).await.into_iter().next()
}
pub fn txt(v: &str) -> ckb_explorer_core::db::Bound {
    ckb_explorer_core::db::Bound::Text(v.to_string())
}
pub fn int(v: i64) -> ckb_explorer_core::db::Bound {
    ckb_explorer_core::db::Bound::Int(v)
}

pub async fn count_bound(s: &AppState, sql: &str, params: &[ckb_explorer_core::db::Bound]) -> i64 {
    one_bound(s, sql, params)
        .await
        .map(|r| crate::http::get_str(&r, "c").parse().unwrap_or(0))
        .unwrap_or(0)
}
pub fn int_list(v: &[String]) -> ckb_explorer_core::db::Bound {
    ckb_explorer_core::db::Bound::IntList(v.iter().map(|x| x.parse().unwrap_or(-1)).collect())
}

pub fn text_list(v: &[String]) -> ckb_explorer_core::db::Bound {
    ckb_explorer_core::db::Bound::TextList(v.to_vec())
}
