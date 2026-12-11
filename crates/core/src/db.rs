use serde_json::{Map, Value};
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::{Column, Row, TypeInfo};

/// Tables with a `deleted_at` (paranoia) column — legacy always filters these out.
pub const SOFT_DELETE_TABLES: &[&str] = &[
    "fiber_graph_channels",
    "fiber_graph_nodes",
    "fiber_udt_cfg_infos",
];
pub fn soft_delete_clause(table: &str, existing_where: &str) -> String {
    if !SOFT_DELETE_TABLES.contains(&table) {
        return existing_where.to_string();
    }
    if existing_where.is_empty() {
        "deleted_at IS NULL".to_string()
    } else if existing_where.contains("deleted_at IS NULL") {
        existing_where.to_string()
    } else {
        format!("({existing_where}) AND deleted_at IS NULL")
    }
}

pub async fn connect(url: &Option<String>) -> Option<PgPool> {
    let url = url.as_ref()?;
    match PgPoolOptions::new().max_connections(5).connect(url).await {
        Ok(p) => Some(p),
        Err(e) => {
            tracing::warn!("postgres connect failed, continuing without DB: {e}");
            None
        }
    }
}

/// Convert a PG row to a JSON map: bytea -> 0xhex string, bigint/numeric -> string,
/// int -> number, bool/text/timestamp preserved. Matches legacy `.to_s` tendency for big values.
pub fn row_to_map(row: &sqlx::postgres::PgRow) -> Map<String, Value> {
    let mut map = Map::new();
    for col in row.columns() {
        let name = col.name();
        let ti = col.type_info();
        let tn = ti.name();
        let v: Value = if name == "deleted_at" {
            match row.try_get::<Option<chrono::NaiveDateTime>, _>(name) {
                Ok(Some(t)) => Value::String(t.to_string()),
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else if tn == "BYTEA" {
            match row.try_get::<Option<Vec<u8>>, _>(name) {
                Ok(Some(b)) => {
                    // Legacy ckb_hash text columns store raw UTF-8 bytes of the string.
                    if ["address_hash", "issuer_address", "txid"].contains(&name) {
                        match String::from_utf8(b.clone()) {
                            Ok(s) => Value::String(s),
                            Err(_) => Value::String(format!("0x{}", hex::encode(&b))),
                        }
                    } else {
                        Value::String(format!("0x{}", hex::encode(b)))
                    }
                }
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else if tn == "INT8" {
            match row.try_get::<Option<i64>, _>(name) {
                Ok(Some(x)) => Value::String(x.to_string()),
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else if tn == "NUMERIC" {
            match row.try_get::<Option<String>, _>(name) {
                Ok(Some(x)) => Value::String(x),
                Ok(None) => Value::Null,
                Err(_) => match row.try_get::<Option<bigdecimal::BigDecimal>, _>(name) {
                    Ok(Some(x)) => Value::String(x.to_string()),
                    _ => Value::Null,
                },
            }
        } else if tn == "INT4" || tn == "INT2" {
            match row.try_get::<Option<i32>, _>(name) {
                Ok(Some(x)) => Value::Number(x.into()),
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else if tn == "BOOL" {
            match row.try_get::<Option<bool>, _>(name) {
                Ok(Some(x)) => Value::Bool(x),
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else if tn == "FLOAT8" || tn == "FLOAT4" {
            match row.try_get::<Option<f64>, _>(name) {
                Ok(Some(x)) => serde_json::json!(x),
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else if tn.contains("TEXT")
            || tn == "VARCHAR"
            || tn == "CHAR"
            || tn == "BPCHAR"
            || tn == "JSON"
            || tn == "JSONB"
        {
            match row.try_get::<Option<String>, _>(name) {
                Ok(Some(x)) => Value::String(x),
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else if tn.starts_with("TIMESTAMP") || tn == "DATE" {
            match row.try_get::<Option<chrono::NaiveDateTime>, _>(name) {
                Ok(Some(x)) => Value::String(x.to_string()),
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else if tn.starts_with("_") || tn.ends_with("[]") {
            match row.try_get::<Option<Vec<String>>, _>(name) {
                Ok(Some(x)) => Value::Array(x.into_iter().map(Value::String).collect()),
                Ok(None) => Value::Null,
                Err(_) => Value::Null,
            }
        } else {
            Value::Null
        };
        map.insert(name.to_string(), v);
    }
    map
}

pub async fn list_rows(pool: &PgPool, sql: &str) -> Result<Vec<Map<String, Value>>, sqlx::Error> {
    let rows = sqlx::query(sql).fetch_all(pool).await?;
    Ok(rows.iter().map(row_to_map).collect())
}

/// Page a table with validated (internal-constant) identifiers. `where_sql` must use ?-free
/// internal constants or already-bound literals from handler code (never raw user input).
pub async fn page_table(
    pool: &PgPool,
    table: &str,
    order_col: &str,
    asc: bool,
    page: i64,
    per: i64,
    where_clause: &str,
) -> Result<(Vec<Map<String, Value>>, i64), sqlx::Error> {
    let where_clause_owned = soft_delete_clause(table, where_clause);
    let where_clause = where_clause_owned.as_str();
    let dir = if asc { "ASC" } else { "DESC" };
    let total_sql = if where_clause.is_empty() {
        format!("SELECT count(*) FROM {table}")
    } else {
        format!("SELECT count(*) FROM {table} WHERE {where_clause}")
    };
    let total: i64 = sqlx::query_scalar(&total_sql).fetch_one(pool).await?;
    let offset = (page - 1).max(0) * per;
    let sql = if where_clause.is_empty() {
        format!("SELECT * FROM {table} ORDER BY {order_col} {dir} LIMIT {per} OFFSET {offset}")
    } else {
        format!("SELECT * FROM {table} WHERE {where_clause} ORDER BY {order_col} {dir} LIMIT {per} OFFSET {offset}")
    };
    Ok((list_rows(pool, &sql).await?, total))
}

pub async fn one_where(
    pool: &PgPool,
    table: &str,
    col: &str,
    val: &str,
) -> Result<Option<Map<String, Value>>, sqlx::Error> {
    // col/table are internal constants; val is bound. Try i64 bind first for numeric cols.
    let sd = if SOFT_DELETE_TABLES.contains(&table) {
        " AND deleted_at IS NULL"
    } else {
        ""
    };
    let sql = format!("SELECT * FROM {table} WHERE {col} = $1{sd} LIMIT 1");
    if let Ok(n) = val.parse::<i64>() {
        if let Ok(row) = sqlx::query(&sql).bind(n).fetch_optional(pool).await {
            return Ok(row.map(|r| row_to_map(&r)));
        }
    }
    let row = sqlx::query(&sql).bind(val).fetch_optional(pool).await?;
    Ok(row.map(|r| row_to_map(&r)))
}

/// Generic bound-parameter list query.
pub enum Bound {
    Text(String),
    Int(i64),
    IntList(Vec<i64>),
    TextList(Vec<String>),
}
pub async fn list_bound(
    pool: &PgPool,
    sql: &str,
    params: &[Bound],
) -> Result<Vec<Map<String, Value>>, sqlx::Error> {
    let mut q = sqlx::query(sql);
    for p in params {
        q = match p {
            Bound::Text(s) => q.bind(s.clone()),
            Bound::Int(n) => q.bind(*n),
            Bound::IntList(v) => q.bind(v.clone()),
            Bound::TextList(v) => q.bind(v.clone()),
        };
    }
    let rows = q.fetch_all(pool).await?;
    Ok(rows.iter().map(row_to_map).collect())
}
