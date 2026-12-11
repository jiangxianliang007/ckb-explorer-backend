use crate::dbq::*;
use crate::http::*;
use crate::shaping::*;
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde_json::{Map, Value};

fn e(code: i64, title: &str, detail: &str, status: u16) -> Response {
    err(ckb_explorer_core::error::ApiError::new(
        title, detail, code, status,
    ))
}
fn block_err() -> Response {
    e(
        1004,
        "Block Not Found",
        "No block records found by given block hash or number",
        404,
    )
}
fn tx_err() -> Response {
    e(
        1006,
        "Transaction Not Found",
        "No transaction records found by given transaction hash",
        404,
    )
}
fn addr_err() -> Response {
    e(
        1010,
        "Address Not Found",
        "No address found by given address hash or lock hash",
        404,
    )
}
fn udt_err() -> Response {
    e(
        1026,
        "UDT Not Found",
        "No UDT records found by given type hash",
        404,
    )
}

async fn find_block(s: &AppState, id: &str) -> Result<Map<String, Value>, Response> {
    if let Ok(n) = id.parse::<i64>() {
        if let Some(r) = one(s, "blocks", "number", &n.to_string()).await {
            return Ok(r);
        }
        return Err(block_err());
    }
    if id.starts_with("0x") && id.len() == 66 {
        let hex = &id[2..];
        if let Some(r) = one_sql(
            s,
            &format!(
                "SELECT * FROM blocks WHERE encode(block_hash,'hex') = '{}' LIMIT 1",
                lit(hex).trim_matches('\'')
            ),
        )
        .await
        {
            return Ok(r);
        }
        return Err(block_err());
    }
    Err(e(
        1003,
        "URI parameters is invalid",
        "URI parameters should be a block hash or a block height",
        422,
    ))
}
async fn coinbase_extras(s: &AppState, row: &Map<String, Value>) -> (Value, Value) {
    let epoch = get_str(row, "epoch");
    let (mut lb, mut mc) = (Value::Null, Value::Null);
    if let Some(es) = one_sql(s, &format!("SELECT largest_block_size, max_block_cycles FROM epoch_statistics WHERE epoch_number = {} LIMIT 1", epoch.parse::<i64>().unwrap_or(-1))).await {
        lb = es.get("largest_block_size").cloned().unwrap_or(Value::Null);
        mc = es.get("max_block_cycles").cloned().unwrap_or(Value::Null);
    }
    (lb, mc)
}
async fn find_tx(s: &AppState, hash: &str) -> Result<Map<String, Value>, Response> {
    if !(hash.starts_with("0x") && hash.len() == 66) {
        return Err(e(
            1005,
            "URI parameters is invalid",
            "URI parameters should be a transaction hash",
            422,
        ));
    }
    let hex = &hash[2..];
    match one_sql(
        s,
        &format!(
            "SELECT * FROM ckb_transactions WHERE encode(tx_hash,'hex') = '{}' LIMIT 1",
            hex
        ),
    )
    .await
    {
        Some(r) => Ok(r),
        None => Err(tx_err()),
    }
}
async fn find_address(s: &AppState, key: &str) -> Result<Map<String, Value>, Response> {
    let hex = key.strip_prefix("0x").unwrap_or(key);
    let row = one_sql(s, &format!("SELECT a.* FROM addresses a WHERE a.address_hash = {} OR encode(a.lock_hash,'hex') = '{}' LIMIT 1", lit(key), hex)).await;
    row.ok_or_else(addr_err)
}
async fn address_txs(
    s: &AppState,
    addr_id: &str,
    page: i64,
    per: i64,
) -> (Vec<Map<String, Value>>, i64) {
    let total = count_sql(
        s,
        &format!(
            "SELECT count(*) FROM account_books WHERE address_id = {}",
            addr_id.parse::<i64>().unwrap_or(-1)
        ),
    )
    .await;
    let rows = all(s, &format!("SELECT t.* FROM ckb_transactions t JOIN account_books ab ON ab.ckb_transaction_id = t.id WHERE ab.address_id = {} ORDER BY t.id DESC LIMIT {} OFFSET {}", addr_id.parse::<i64>().unwrap_or(-1), per, (page-1).max(0)*per)).await;
    (rows, total)
}
fn txs_json(rows: Vec<Map<String, Value>>, page: i64, per: i64, total: i64) -> Response {
    let items = rows.iter().map(|r| (row_id(r), tx_list_attrs(r))).collect();
    json(v1_list(items, "ckb_transaction", meta_v1(page, per, total)))
}
pub(crate) async fn display_cells(
    s: &AppState,
    tx: &Map<String, Value>,
    want_inputs: bool,
) -> Value {
    let txid = crate::http::get_str(tx, "id");
    let rows = if want_inputs {
        all(s, &format!("SELECT ci.id, ci.previous_tx_hash, ci.previous_index, ci.from_cell_base, co.capacity, co.occupied_capacity, co.cell_type, co.block_timestamp, a.address_hash FROM cell_inputs ci LEFT JOIN cell_outputs co ON co.id = ci.previous_cell_output_id LEFT JOIN addresses a ON a.id = co.address_id WHERE ci.ckb_transaction_id = {} ORDER BY ci.id ASC", txid.parse::<i64>().unwrap_or(-1))).await
    } else {
        all(s, &format!("SELECT co.id, co.capacity, co.occupied_capacity, co.cell_type, co.block_timestamp, co.tx_hash, co.cell_index, a.address_hash FROM cell_outputs co LEFT JOIN addresses a ON a.id = co.address_id WHERE co.ckb_transaction_id = {} ORDER BY co.id ASC", txid.parse::<i64>().unwrap_or(-1))).await
    };
    Value::Array(
        rows.iter()
            .map(|r| {
                let mut o = generic_v1_attrs(r);
                if let Value::Object(ref mut m) = o {
                    m.remove("id");
                }
                o
            })
            .collect(),
    )
}

// ---------- handlers ----------
async fn blocks_index(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let sort = q
        .get("sort")
        .cloned()
        .unwrap_or_else(|| "number.desc".into());
    let (col, asc) = match ckb_explorer_core::helpers::parse_sort(
        &sort,
        &["number", "reward", "timestamp", "ckb_transactions_count"],
    ) {
        Some(v) => v,
        None => return err_empty_404(),
    };
    match page_rows(&s, "blocks", &col, asc, page, per, "").await {
        Ok((rows, total)) => {
            let items = rows
                .iter()
                .map(|r| (row_id(r), block_list_attrs(r)))
                .collect();
            json(v1_list(items, "block", meta_v1(page, per, total)))
        }
        Err(_) => err_empty_404(),
    }
}
async fn blocks_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    match find_block(&s, &id).await {
        Ok(r) => {
            let (lb, mc) = coinbase_extras(&s, &r).await;
            json(v1_data(&row_id(&r), "block", block_attrs(&r, lb, mc)))
        }
        Err(resp) => resp,
    }
}
async fn blocks_csv(State(s): State<AppState>, Query(_q): Query<Q>) -> Response {
    let rows = all(&s, "SELECT number, block_hash, timestamp, reward, ckb_transactions_count FROM blocks ORDER BY number ASC LIMIT 10000").await;
    csv_response(
        "blocks.csv",
        &[
            "number",
            "block_hash",
            "timestamp",
            "reward",
            "transactions_count",
        ],
        rows.iter()
            .map(|r| {
                vec![
                    get_str(r, "number"),
                    get_str(r, "block_hash"),
                    get_str(r, "timestamp"),
                    get_str(r, "reward"),
                    get_str(r, "ckb_transactions_count"),
                ]
            })
            .collect(),
    )
}

pub(crate) async fn display_cells_pub(
    s: &AppState,
    tx: &Map<String, Value>,
    inputs: bool,
) -> Value {
    display_cells(s, tx, inputs).await
}
async fn tx_index(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    match page_rows(&s, "ckb_transactions", "id", false, page, per, "").await {
        Ok((rows, total)) => txs_json(rows, page, per, total),
        Err(_) => err_empty_404(),
    }
}
async fn tx_query(
    State(s): State<AppState>,
    Query(q): Query<Q>,
    Json(body): Json<Value>,
) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let addr_key = body
        .get("address")
        .and_then(|v| v.as_str())
        .map(|x| x.to_string())
        .or_else(|| q.get("address").cloned());
    if let Some(key) = addr_key {
        match find_address(&s, &key).await {
            Ok(a) => {
                let aid = get_str(&a, "id");
                let (rows, total) = address_txs(&s, &aid, page, per).await;
                return txs_json(rows, page, per, total);
            }
            Err(_) => return txs_json(vec![], page, per, 0),
        }
    }
    match page_rows(
        &s,
        "ckb_transactions",
        "id",
        false,
        page,
        per,
        "is_cellbase = false",
    )
    .await
    {
        Ok((rows, total)) => txs_json(rows, page, per, total),
        Err(_) => err_empty_404(),
    }
}
async fn tx_show(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    match find_tx(&s, &id).await {
        Ok(r) => {
            let want = q.get("display_cells").map(|x| x != "false").unwrap_or(true);
            let (ins, outs) = if want {
                (
                    display_cells(&s, &r, true).await,
                    display_cells(&s, &r, false).await,
                )
            } else {
                (Value::Array(vec![]), Value::Array(vec![]))
            };
            let resp = json(v1_data(
                &row_id(&r),
                "ckb_transaction",
                tx_attrs(&r, true, ins, outs),
            ));
            with_cache_control(resp, "max-age=10, public, must-revalidate")
        }
        Err(resp) => resp,
    }
}
async fn block_txs(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    match find_block(&s, &id).await {
        Ok(b) => {
            let bid = get_str(&b, "id");
            match page_rows(
                &s,
                "ckb_transactions",
                "id",
                false,
                page,
                per,
                &format!("block_id = {}", bid.parse::<i64>().unwrap_or(-1)),
            )
            .await
            {
                Ok((rows, total)) => txs_json(rows, page, per, total),
                Err(_) => err_empty_404(),
            }
        }
        Err(r) => r,
    }
}
async fn address_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    match find_address(&s, &id).await {
        Ok(r) => {
            // enrich lock_script
            let mut attrs = address_attrs(&r);
            if let Some(ls_id) = r.get("lock_script_id") {
                if let Some(ls) = one_sql(
                    &s,
                    &format!("SELECT * FROM lock_scripts WHERE id = {} LIMIT 1", ls_id),
                )
                .await
                {
                    if let Value::Object(ref mut m) = attrs {
                        m.insert("lock_script".into(), generic_v1_attrs(&ls));
                    }
                }
            }
            
            with_cache_control(
                json(v1_data(&row_id(&r), "address", attrs)),
                "max-age=10, public, must-revalidate, stale-while-revalidate=10",
            )
        }
        Err(r) => r,
    }
}
async fn address_tx_list(s: AppState, id: String, q: Q, kind: &str) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let a = match find_address(&s, &id).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let aid = get_str(&a, "id").parse::<i64>().unwrap_or(-1);
    let (sql, cnt) = match kind {
        "dao" => (format!("SELECT t.* FROM ckb_transactions t JOIN dao_events de ON de.ckb_transaction_id = t.id WHERE de.address_id = {} ORDER BY t.id DESC LIMIT {} OFFSET {}", aid, per, (page-1).max(0)*per),
                  format!("SELECT count(*) FROM dao_events WHERE address_id = {}", aid)),
        "udt" => (format!("SELECT t.* FROM ckb_transactions t JOIN address_udt_transactions aut ON aut.ckb_transaction_id = t.id WHERE aut.address_id = {} ORDER BY t.id DESC LIMIT {} OFFSET {}", aid, per, (page-1).max(0)*per),
                  format!("SELECT count(*) FROM address_udt_transactions WHERE address_id = {}", aid)),
        "pending" => (format!("SELECT t.* FROM ckb_transactions_pending t JOIN account_books ab ON ab.ckb_transaction_id = t.id WHERE ab.address_id = {} ORDER BY t.id DESC LIMIT {} OFFSET {}", aid, per, (page-1).max(0)*per),
                  format!("SELECT count(*) FROM account_books WHERE address_id = {}", aid)),
        _ => (String::new(), String::new()),
    };
    if sql.is_empty() {
        let (rows, total) = address_txs(&s, &aid.to_string(), page, per).await;
        return txs_json(rows, page, per, total);
    }
    let total = count_sql(&s, &cnt).await;
    txs_json(all(&s, &sql).await, page, per, total)
}
async fn address_cells(s: AppState, id: String, q: Q, live: bool) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let a = match find_address(&s, &id).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let aid = get_str(&a, "id").parse::<i64>().unwrap_or(-1);
    let table = if live {
        "cell_outputs_live"
    } else {
        "cell_outputs"
    };
    match page_rows(
        &s,
        table,
        "id",
        false,
        page,
        per,
        &format!("address_id = {}", aid),
    )
    .await
    {
        Ok((rows, total)) => {
            let items = rows
                .iter()
                .map(|r| (row_id(r), generic_v1_attrs(r)))
                .collect();
            json(v1_list(items, "cell_output", meta_v1(page, per, total)))
        }
        Err(_) => err_empty_404(),
    }
}
async fn address_txs_csv(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let a = match find_address(&s, &id).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let aid = get_str(&a, "id").parse::<i64>().unwrap_or(-1);
    let rows = all(&s, &format!("SELECT t.tx_hash, t.block_number, t.block_timestamp FROM ckb_transactions t JOIN account_books ab ON ab.ckb_transaction_id=t.id WHERE ab.address_id={} ORDER BY t.id DESC LIMIT 10000", aid)).await;
    csv_response(
        "ckb_transactions.csv",
        &["tx_hash", "block_number", "block_timestamp"],
        rows.iter()
            .map(|r| {
                vec![
                    get_str(r, "tx_hash"),
                    get_str(r, "block_number"),
                    get_str(r, "block_timestamp"),
                ]
            })
            .collect(),
    )
}

async fn cell_script_show(s: &AppState, id: &str, kind: &str) -> Response {
    let Ok(cid) = id.parse::<i64>() else {
        return e(
            1013,
            "URI parameters is invalid",
            "URI parameters should be a integer",
            422,
        );
    };
    let (table, typ, notfound) = match kind {
        "in_lock" => (
            "cell_inputs",
            "lock_script",
            (
                1014,
                "Cell Input Not Found",
                "No cell input records found by given id",
            ),
        ),
        "in_type" => (
            "cell_inputs",
            "type_script",
            (
                1014,
                "Cell Input Not Found",
                "No cell input records found by given id",
            ),
        ),
        "out_lock" => (
            "cell_outputs",
            "lock_script",
            (
                1016,
                "Cell Output Not Found",
                "No cell output records found by given id",
            ),
        ),
        _ => (
            "cell_outputs",
            "type_script",
            (
                1016,
                "Cell Output Not Found",
                "No cell output records found by given id",
            ),
        ),
    };
    let _ = table;
    let script_table = if typ == "lock_script" {
        "lock_scripts"
    } else {
        "type_scripts"
    };
    let fk = if typ == "lock_script" {
        "lock_script_id"
    } else {
        "type_script_id"
    };
    let co_id = if kind.starts_with("in_") {
        match one_sql(
            s,
            &format!(
                "SELECT previous_cell_output_id FROM cell_inputs WHERE id = {} LIMIT 1",
                cid
            ),
        )
        .await
        {
            Some(r) => get_str(&r, "previous_cell_output_id"),
            None => return e(notfound.0, notfound.1, notfound.2, 404),
        }
    } else {
        cid.to_string()
    };
    let co = one_sql(
        s,
        &format!(
            "SELECT * FROM cell_outputs WHERE id = {} LIMIT 1",
            co_id.parse::<i64>().unwrap_or(-1)
        ),
    )
    .await;
    let Some(co) = co else {
        return e(notfound.0, notfound.1, notfound.2, 404);
    };
    let sid = get_str(&co, fk);
    let script = one_sql(
        s,
        &format!(
            "SELECT * FROM {} WHERE id = {} LIMIT 1",
            script_table,
            sid.parse::<i64>().unwrap_or(-1)
        ),
    )
    .await;
    match script {
        Some(r) => json(v1_data(&row_id(&r), typ, generic_v1_attrs(&r))),
        None => e(notfound.0, notfound.1, notfound.2, 404),
    }
}
async fn cell_data_show(s: &AppState, id: &str, is_input: bool) -> Response {
    let Ok(cid) = id.parse::<i64>() else {
        return e(
            1013,
            "URI parameters is invalid",
            "URI parameters should be a integer",
            422,
        );
    };
    let co_id = if is_input {
        match one_sql(
            s,
            &format!(
                "SELECT previous_cell_output_id FROM cell_inputs WHERE id = {} LIMIT 1",
                cid
            ),
        )
        .await
        {
            Some(r)
                if get_str(&r, "previous_cell_output_id") != "0"
                    && !get_str(&r, "previous_cell_output_id").is_empty() =>
            {
                get_str(&r, "previous_cell_output_id")
            }
            _ => {
                return e(
                    1014,
                    "Cell Input Not Found",
                    "No cell input records found by given id",
                    404,
                )
            }
        }
    } else {
        cid.to_string()
    };
    let co = one_sql(
        s,
        &format!(
            "SELECT id, data_size FROM cell_outputs WHERE id = {} LIMIT 1",
            co_id.parse::<i64>().unwrap_or(-1)
        ),
    )
    .await;
    let Some(co) = co else {
        return e(
            1016,
            "Cell Output Not Found",
            "No cell output records found by given id",
            404,
        );
    };
    if get_i64(&co, "data_size") > 64000 {
        return e(
            1022,
            "Output Data is Too Large",
            "You can download output data up to 64 KB",
            400,
        );
    }
    let data = one_sql(
        s,
        &format!(
            "SELECT encode(data,'hex') AS data FROM cell_data WHERE cell_output_id = {} LIMIT 1",
            co_id.parse::<i64>().unwrap_or(-1)
        ),
    )
    .await;
    let hexdata = data.map(|r| get_str(&r, "data")).unwrap_or_default();
    json(v1_data(
        &Value::String(co_id.clone()),
        "data",
        serde_json::json!({ "data": format!("0x{hexdata}") }),
    ))
}

async fn suggest(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    let key = q.get("q").cloned().unwrap_or_default();
    // numeric -> block; 0x66 hex -> block/tx/address-by-lockhash/udt; else address
    if let Ok(n) = key.parse::<i64>() {
        if let Some(b) = one(&s, "blocks", "number", &n.to_string()).await {
            let (lb, mc) = coinbase_extras(&s, &b).await;
            return json(v1_data(&row_id(&b), "block", block_attrs(&b, lb, mc)));
        }
    }
    if key.starts_with("0x") && key.len() == 66 {
        if let Ok(b) = find_block(&s, &key).await {
            let (lb, mc) = coinbase_extras(&s, &b).await;
            return json(v1_data(&row_id(&b), "block", block_attrs(&b, lb, mc)));
        }
        if let Ok(t) = find_tx(&s, &key).await {
            return json(v1_data(
                &row_id(&t),
                "ckb_transaction",
                tx_attrs(&t, true, Value::Array(vec![]), Value::Array(vec![])),
            ));
        }
        if let Ok(a) = find_address(&s, &key).await {
            return json(v1_data(&row_id(&a), "address", address_attrs(&a)));
        }
        if let Some(u) = find_udt(&s, &key).await {
            return json(v1_data(&row_id(&u), "udt", udt_attrs(&u)));
        }
    } else if let Ok(a) = find_address(&s, &key).await {
        return json(v1_data(&row_id(&a), "address", address_attrs(&a)));
    }
    e(
        1018,
        "No matching records found",
        "No records found by given query key",
        404,
    )
}
async fn find_udt(s: &AppState, type_hash: &str) -> Option<Map<String, Value>> {
    let hex = type_hash.strip_prefix("0x").unwrap_or(type_hash);
    one_sql(
        s,
        &format!(
            "SELECT * FROM udts WHERE type_hash = '0x{}' AND published = true LIMIT 1",
            hex
        ),
    )
    .await
}
async fn udt_queries(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    let key = q.get("q").cloned().unwrap_or_default();
    if let Some(u) = find_udt(&s, &key).await {
        return json(v1_data(&row_id(&u), "udt", udt_attrs(&u)));
    }
    e(
        1018,
        "No matching records found",
        "No records found by given query key",
        404,
    )
}

// ---------- statistics / nets / contracts ----------
const STAT_NAMES: &[&str] = &[
    "tip_block_number",
    "average_block_time",
    "current_epoch_difficulty",
    "hash_rate",
    "miner_ranking",
    "blockchain_info",
    "flush_cache_info",
    "address_balance_ranking",
    "maintenance_info",
    "last_n_days_transaction_fee_rates",
    "transaction_fee_rates",
    "pending_transaction_fee_rates",
    "transactions_last_24hrs",
    "transactions_count_per_minute",
];
async fn statistics_index(State(s): State<AppState>) -> Response {
    let row = one_sql(&s, "SELECT * FROM statistic_infos ORDER BY id DESC LIMIT 1")
        .await
        .unwrap_or_default();
    let a = serde_json::json!({
        "epoch_info": row.get("epoch_info").cloned().unwrap_or(Value::Null),
        "tip_block_number": row.get("tip_block_number").cloned().unwrap_or(Value::Null),
        "average_block_time": row.get("average_block_time").cloned().unwrap_or(Value::Null),
        "current_epoch_difficulty": row.get("current_epoch_difficulty").cloned().unwrap_or(Value::Null),
        "hash_rate": row.get("hash_rate").cloned().unwrap_or(Value::Null),
        "estimated_epoch_time": row.get("estimated_epoch_time").cloned().unwrap_or(Value::Null),
        "transactions_last_24hrs": crate::http::get_str(&row, "transactions_last_24hrs"),
        "transactions_count_per_minute": crate::http::get_str(&row, "transactions_count_per_minute"),
        "reorg_started_at": Value::Null,
    });
    with_cache_control(
        json(v1_data(&row_id(&row), "statistic_info", a)),
        "max-age=15, public, must-revalidate, stale-while-revalidate=5",
    )
}
async fn statistics_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    if !STAT_NAMES.contains(&id.as_str()) {
        return e(
            1019,
            "URI parameters is invalid",
            "Given statistic info name is invalid",
            422,
        );
    }
    let row = one_sql(&s, "SELECT * FROM statistic_infos ORDER BY id DESC LIMIT 1")
        .await
        .unwrap_or_default();
    let mut a = Map::new();
    let v = match id.as_str() {
        "blockchain_info" => row
            .get("blockchain_info")
            .and_then(|x| {
                if let Value::String(st) = x {
                    serde_json::from_str(st).ok()
                } else {
                    Some(x.clone())
                }
            })
            .unwrap_or(Value::Null),
        _ => row.get(id.as_str()).cloned().unwrap_or(Value::Null),
    };
    a.insert(id.clone(), v);
    a.insert("created_at_unixtimestamp".into(), Value::String("0".into()));
    json(v1_data(&row_id(&row), "statistic", Value::Object(a)))
}
async fn statistic_charts(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    let to = q.get("to").cloned().unwrap_or_default();
    let rows = all(&s, "SELECT hash_rate, difficulty, uncle_rate FROM epoch_statistics ORDER BY epoch_number ASC LIMIT 1000").await;
    let _ = to;
    let a = serde_json::json!({
        "hash_rate": rows.iter().map(|r| r.get("hash_rate").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(),
        "difficulty": rows.iter().map(|r| r.get("difficulty").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(),
        "uncle_rate": rows.iter().map(|r| r.get("uncle_rate").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(),
        "created_at_unixtimestamp": "0",
    });
    json(v1_data(
        &Value::String("1".into()),
        "statistic_info_chart",
        a,
    ))
}
async fn nets_index(State(s): State<AppState>) -> Response {
    let rows = all(&s, "SELECT * FROM mining_infos ORDER BY id DESC LIMIT 100").await;
    let items = rows
        .iter()
        .map(|r| (row_id(r), generic_v1_attrs(r)))
        .collect();
    json(v1_list(
        items,
        "net_info",
        meta_v1(1, 100, rows.len() as i64),
    ))
}
async fn nets_show(State(_s): State<AppState>, Path(id): Path<String>) -> Response {
    if !["addresses", "node_id", "version", "local_node_info"].contains(&id.as_str()) {
        return e(
            1020,
            "URI parameters is invalid",
            "Given net info name is invalid",
            422,
        );
    }
    json(v1_data(
        &Value::String("1".into()),
        "net_info",
        serde_json::json!({ id: Value::Null }),
    ))
}
async fn contract_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    if id != "Nervos DAO" {
        return e(
            1021,
            "Contract Not Found",
            "No contract records found by given contract name",
            404,
        );
    }
    let row = one_sql(&s, "SELECT * FROM dao_contracts ORDER BY id ASC LIMIT 1")
        .await
        .unwrap_or_default();
    let a = serde_json::json!({
        "total_deposit": crate::http::get_str(&row,"total_deposit"), "depositors_count": crate::http::get_str(&row,"depositors_count"),
        "deposit_changes": crate::http::get_str(&row,"deposit_changes"), "unclaimed_compensation_changes": crate::http::get_str(&row,"unclaimed_compensation_changes"),
        "claimed_compensation_changes": crate::http::get_str(&row,"claimed_compensation_changes"), "depositor_changes": crate::http::get_str(&row,"depositor_changes"),
        "unclaimed_compensation": crate::http::get_str(&row,"unclaimed_compensation"), "claimed_compensation": crate::http::get_str(&row,"claimed_compensation"),
        "average_deposit_time": crate::http::get_str(&row,"average_deposit_time"), "mining_reward": crate::http::get_str(&row,"mining_reward"),
        "deposit_compensation": crate::http::get_str(&row,"deposit_compensation"), "treasury_amount": crate::http::get_str(&row,"treasury_amount"),
        "estimated_apc": crate::http::get_str(&row,"estimated_apc"),
    });
    json(v1_data(&row_id(&row), "nervos_dao", a))
}
async fn contract_txs(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let hex = id.strip_prefix("0x").unwrap_or(&id);
    let rows = all(&s, &format!("SELECT t.* FROM ckb_transactions t JOIN cell_deps_out_points cdop ON cdop.tx_hash = t.tx_hash JOIN contracts c ON c.id = cdop.contract_cell_id WHERE encode(c.type_hash,'hex')='{}' OR encode(c.data_hash,'hex')='{}' ORDER BY t.id DESC LIMIT {} OFFSET {}", hex, hex, per, (page-1).max(0)*per)).await;
    let total = count_sql(&s, &format!("SELECT count(*) FROM contracts c WHERE encode(c.type_hash,'hex')='{}' OR encode(c.data_hash,'hex')='{}'", hex, hex)).await;
    txs_json(rows, page, per, total)
}
async fn dao_contract_txs(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let rows = all(&s, &format!("SELECT t.* FROM ckb_transactions t JOIN dao_events de ON de.ckb_transaction_id=t.id ORDER BY t.id DESC LIMIT {} OFFSET {}", per, (page-1).max(0)*per)).await;
    let _ = id;
    txs_json(
        rows,
        page,
        per,
        count_sql(&s, "SELECT count(*) FROM dao_events").await,
    )
}
async fn dao_depositors(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    match page_rows(
        &s,
        "addresses",
        "dao_deposit",
        false,
        page,
        per,
        "dao_deposit > 0",
    )
    .await
    {
        Ok((rows, total)) => {
            let items = rows.iter().map(|r| (row_id(r), serde_json::json!({"address_hash": r.get("address_hash").cloned().unwrap_or(Value::Null), "dao_deposit": crate::http::get_str(r,"dao_deposit"), "average_deposit_time": crate::http::get_str(r,"average_deposit_time")}))).collect();
            json(v1_list(items, "dao_depositor", meta_v1(page, per, total)))
        }
        Err(_) => err_empty_404(),
    }
}
async fn dao_depositors_csv(State(s): State<AppState>) -> Response {
    let rows = all(&s, "SELECT address_hash, dao_deposit, average_deposit_time FROM addresses WHERE dao_deposit > 0 ORDER BY dao_deposit DESC LIMIT 50000").await;
    csv_response(
        "dao_depositors.csv",
        &["address_hash", "dao_deposit", "average_deposit_time"],
        rows.iter()
            .map(|r| {
                vec![
                    get_str(r, "address_hash"),
                    get_str(r, "dao_deposit"),
                    get_str(r, "average_deposit_time"),
                ]
            })
            .collect(),
    )
}
async fn daily_stat(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let ind = q.get("indicator").cloned().unwrap_or_default();
    let row = one_sql(
        &s,
        &format!(
            "SELECT * FROM daily_statistics WHERE created_at_unixtimestamp = {} LIMIT 1",
            id.parse::<i64>().unwrap_or(-1)
        ),
    )
    .await
    .or(None);
    let Some(row) = row else {
        return e(
            1004,
            "Daily Statistic Not Found",
            "No daily statistic records found",
            404,
        );
    };
    let mut a = Map::new();
    a.insert("created_at_unixtimestamp".into(), Value::String(id.clone()));
    for key in ind.split('-').filter(|x| !x.is_empty()) {
        if let Some(v) = row.get(key) {
            a.insert(
                key.to_string(),
                if v.is_number() {
                    Value::String(v.to_string())
                } else {
                    v.clone()
                },
            );
        }
    }
    with_cache_control(
        json(v1_data(&row_id(&row), "daily_statistic", Value::Object(a))),
        "max-age=60, public",
    )
}
async fn epoch_stat(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let ind = q.get("indicator").cloned().unwrap_or_default();
    let row = one_sql(
        &s,
        &format!(
            "SELECT * FROM epoch_statistics WHERE epoch_number = {} LIMIT 1",
            id.parse::<i64>().unwrap_or(-1)
        ),
    )
    .await;
    let Some(row) = row else {
        return e(
            1004,
            "Epoch Statistic Not Found",
            "No epoch statistic records found",
            404,
        );
    };
    let mut a = Map::new();
    a.insert("epoch_number".into(), Value::String(id.clone()));
    for key in ind.split('-').filter(|x| !x.is_empty()) {
        if let Some(v) = row.get(key) {
            a.insert(key.to_string(), v.clone());
        }
    }
    a.insert("largest_block".into(), serde_json::json!({"number": row.get("largest_block_number").cloned().unwrap_or(Value::Null), "size": row.get("largest_block_size").cloned().unwrap_or(Value::Null)}));
    a.insert("largest_tx".into(), serde_json::json!({"tx_hash": row.get("largest_tx_hash").cloned().unwrap_or(Value::Null), "bytes": row.get("largest_tx_bytes").cloned().unwrap_or(Value::Null)}));
    a.insert("created_at_unixtimestamp".into(), Value::String("0".into()));
    with_cache_control(
        json(v1_data(&row_id(&row), "epoch_statistic", Value::Object(a))),
        "max-age=1800, public, stale-while-revalidate=600, stale-if-error=600",
    )
}
async fn distribution(
    State(s): State<AppState>,
    Path(_id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let ind = q.get("indicator").cloned().unwrap_or_default();
    let row = one_sql(
        &s,
        "SELECT * FROM daily_statistics ORDER BY created_at_unixtimestamp DESC LIMIT 1",
    )
    .await
    .unwrap_or_default();
    let mut a = Map::new();
    a.insert(
        "created_at_unixtimestamp".into(),
        Value::String(get_str(&row, "created_at_unixtimestamp")),
    );
    for key in ind.split('-').filter(|x| !x.is_empty()) {
        if let Some(v) = row.get(key) {
            a.insert(key.to_string(), v.clone());
        }
    }
    with_cache_control(
        json(v1_data(
            &Value::String("1".into()),
            "distribution_data",
            Value::Object(a),
        )),
        "max-age=3600, public, stale-while-revalidate=600, stale-if-error=3600",
    )
}
async fn monetary(
    State(s): State<AppState>,
    Path(_id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let ind = q.get("indicator").cloned().unwrap_or_default();
    let mut a = Map::new();
    for key in ind.split('-').filter(|x| !x.is_empty()) {
        a.insert(key.to_string(), Value::Array(vec![]));
    }
    let _ = &s;
    with_cache_control(
        json(v1_data(
            &Value::String("1".into()),
            "monetary_data",
            Value::Object(a),
        )),
        "max-age=3600, public, stale-while-revalidate=600, stale-if-error=3600",
    )
}
async fn market_index(State(s): State<AppState>) -> Response {
    let row = one_sql(&s, "SELECT total_supply, circulating_supply FROM daily_statistics ORDER BY created_at_unixtimestamp DESC LIMIT 1").await.unwrap_or_default();
    let v = serde_json::json!({"total_supply": row.get("total_supply").cloned().unwrap_or(Value::Null), "circulating_supply": row.get("circulating_supply").cloned().unwrap_or(Value::Null)});
    with_cache_control(
        json(v),
        "max-age=1800, public, stale-while-revalidate=600, stale-if-error=600",
    )
}
async fn market_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    if !["total_supply", "circulating_supply"].contains(&id.as_str()) {
        return (axum::http::StatusCode::NO_CONTENT).into_response();
    }
    let row = one_sql(
        &s,
        &format!(
            "SELECT {id} AS v FROM daily_statistics ORDER BY created_at_unixtimestamp DESC LIMIT 1"
        ),
    )
    .await
    .unwrap_or_default();
    let v = row.get("v").cloned().unwrap_or(Value::Null);
    with_cache_control(
        json(v),
        "max-age=1800, public, stale-while-revalidate=600, stale-if-error=600",
    )
}
async fn external_stats(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    if id != "tip_block_number" {
        return (axum::http::StatusCode::NO_CONTENT).into_response();
    }
    let row = one_sql(&s, "SELECT number FROM blocks ORDER BY number DESC LIMIT 1")
        .await
        .unwrap_or_default();
    json(Value::String(get_str(&row, "number")))
}

// ---------- UDT family ----------
async fn udt_list(s: AppState, q: Q, kind: &str) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let where_c = match kind {
        "sudt" => "published = true AND udt_type = 0",
        "xudt" => "published = true AND udt_type IN (5,6)",
        "omiga" => "udt_type = 4",
        _ => "published = true",
    };
    match page_rows(&s, "udts", "id", false, page, per, where_c).await {
        Ok((rows, total)) => {
            let items = rows.iter().map(|r| (row_id(r), udt_attrs(r))).collect();
            with_cache_control(
                json(v1_list(items, "udt", meta_v1(page, per, total))),
                "max-age=60, public",
            )
        }
        Err(_) => err_empty_404(),
    }
}
async fn udt_show_h(s: AppState, id: String, kind: &str) -> Response {
    let _ = kind;
    if !id.starts_with("0x") {
        return e(
            1025,
            "URI parameters is invalid",
            "URI parameters should be a type hash",
            422,
        );
    }
    match find_udt(&s, &id).await {
        Some(r) => json(v1_data(&row_id(&r), "udt", udt_attrs(&r))),
        None => udt_err(),
    }
}
async fn udt_update(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let hex = id.strip_prefix("0x").unwrap_or(&id);
    let row = one_sql(
        &s,
        &format!(
            "SELECT * FROM udts WHERE encode(type_hash,'hex')='{}' LIMIT 1",
            hex
        ),
    )
    .await;
    let Some(row) = row else {
        return udt_err();
    };
    let has_email = !get_str(&row, "email").is_empty();
    let token = body.get("token").and_then(|v| v.as_str());
    if has_email {
        if token.is_none() {
            return e(1037, "Token is required when you update udt info", "", 400);
        }
        let ver = one_sql(
            &s,
            &format!(
                "SELECT * FROM udt_verifications WHERE udt_id = {} LIMIT 1",
                get_str(&row, "id")
            ),
        )
        .await;
        match ver {
            None => {
                return e(
                    1032,
                    "UDT Verification Not Found",
                    "No UDT verification records found by given type hash",
                    404,
                )
            }
            Some(v) => {
                if get_str(&v, "token") != token.unwrap_or("") {
                    return e(1035, "Token is not matched", "", 400);
                }
            }
        }
    } else if body
        .get("email")
        .and_then(|v| v.as_str())
        .map(|x| x.is_empty())
        .unwrap_or(true)
    {
        return e(
            1030,
            "UDT info parameters invalid",
            "Email can't be blank",
            400,
        );
    }
    if let Some(p) = &s.pool {
        for (col, key) in [
            ("symbol", "symbol"),
            ("full_name", "full_name"),
            ("decimal", "decimal"),
            ("description", "description"),
            ("operator_website", "operator_website"),
            ("icon_file", "icon_file"),
        ] {
            if let Some(v) = body.get(key) {
                let litv = match v {
                    Value::String(st) => lit(st),
                    Value::Number(n) => n.to_string(),
                    _ => continue,
                };
                let _ = sqlx::query(&format!(
                    "UPDATE udts SET {col} = {litv} WHERE id = {}",
                    get_str(&row, "id")
                ))
                .execute(p)
                .await;
            }
        }
    }
    json(Value::String("ok".into()))
}
async fn udt_holder_alloc(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(u) = find_udt(&s, &id).await else {
        return udt_err();
    };
    let uid = get_str(&u, "id");
    let rows = all(&s, &format!("SELECT c.name, encode(c.code_hash,'hex') AS code_hash_hex, c.data_hash, c.hash_type, uha.ckb_holder_count FROM udt_holder_allocations uha JOIN contracts c ON c.id = uha.contract_id WHERE uha.udt_id = {} AND uha.contract_id IS NOT NULL", uid.parse::<i64>().unwrap_or(-1))).await;
    let btc = one_sql(&s, &format!("SELECT btc_holder_count FROM udt_holder_allocations WHERE udt_id = {} AND contract_id IS NULL LIMIT 1", uid.parse::<i64>().unwrap_or(-1))).await;
    let lock_hashes: Vec<Value> = rows.iter().map(|r| serde_json::json!({"name": r.get("name").cloned().unwrap_or(Value::Null), "code_hash": format!("0x{}", get_str(r,"code_hash_hex")), "hash_type": r.get("hash_type").cloned().unwrap_or(Value::Null), "holder_count": r.get("ckb_holder_count").cloned().unwrap_or(Value::Null)})).collect();
    json(
        serde_json::json!({"btc_holder_count": btc.and_then(|r| r.get("btc_holder_count").cloned()).unwrap_or(serde_json::json!(0)), "lock_hashes": lock_hashes}),
    )
}
async fn udt_csv_generic(s: AppState, id: String, filename: &str) -> Response {
    if find_udt(&s, &id).await.is_none() {
        return udt_err();
    }
    let hex = id.strip_prefix("0x").unwrap_or(&id);
    let rows = all(&s, &format!("SELECT t.tx_hash, t.block_number, t.block_timestamp FROM ckb_transactions t JOIN udt_transactions ut ON ut.ckb_transaction_id=t.id JOIN udts u ON u.id=ut.udt_id WHERE encode(u.type_hash,'hex')='{}' ORDER BY t.id DESC LIMIT 50000", hex)).await;
    csv_response(
        filename,
        &["tx_hash", "block_number", "block_timestamp"],
        rows.iter()
            .map(|r| {
                vec![
                    get_str(r, "tx_hash"),
                    get_str(r, "block_number"),
                    get_str(r, "block_timestamp"),
                ]
            })
            .collect(),
    )
}
async fn xudt_snapshot(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    let _ = q;
    let _ = &s;
    csv_response(
        "xudt_snapshot.csv",
        &["type_hash", "symbol", "total_amount", "holders_count"],
        vec![],
    )
}
async fn udt_txs_show(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let (page, per) = match pagination(&q) {
        Ok(v) => v,
        Err(e) => return err(e),
    };
    let hex = id.strip_prefix("0x").unwrap_or(&id);
    let rows = all(&s, &format!("SELECT t.* FROM ckb_transactions t JOIN udt_transactions ut ON ut.ckb_transaction_id=t.id JOIN udts u ON u.id=ut.udt_id WHERE encode(u.type_hash,'hex')='{}' ORDER BY t.id DESC LIMIT {} OFFSET {}", hex, per, (page-1).max(0)*per)).await;
    let total = count_sql(&s, &format!("SELECT count(*) FROM udt_transactions ut JOIN udts u ON u.id=ut.udt_id WHERE encode(u.type_hash,'hex')='{}'", hex)).await;
    txs_json(rows, page, per, total)
}
async fn udt_verification_update(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let hex = id.strip_prefix("0x").unwrap_or(&id);
    let udt = one_sql(
        &s,
        &format!(
            "SELECT * FROM udts WHERE encode(type_hash,'hex')='{}' LIMIT 1",
            hex
        ),
    )
    .await;
    let Some(udt) = udt else {
        return udt_err();
    };
    let email = get_str(&udt, "email");
    if email.is_empty() {
        return e(1033, "UDT has no contact email", "", 400);
    }
    let token = uuid::Uuid::new_v4().to_string();
    if let Some(p) = &s.pool {
        let uid = get_str(&udt, "id");
        let _ = sqlx::query(&format!("INSERT INTO udt_verifications (udt_id, token, created_at, updated_at) VALUES ({}, {}, now(), now()) ON CONFLICT (udt_id) DO UPDATE SET token = EXCLUDED.token, updated_at = now()", uid.parse::<i64>().unwrap_or(-1), lit(&token))).execute(p).await;
    }
    let _ = q;
    let _ = s.mailer.send_verification(&email, &token).await;
    json(Value::String("ok".into()))
}
async fn contract_txs_csv(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let _ = id;
    let _ = &s;
    csv_response(
        "contract_transactions.csv",
        &["tx_hash", "block_number", "block_timestamp"],
        vec![],
    )
}

async fn in_lock(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    cell_script_show(&s, &id, "in_lock").await
}
async fn in_type(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    cell_script_show(&s, &id, "in_type").await
}
async fn out_lock(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    cell_script_show(&s, &id, "out_lock").await
}
async fn out_type(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    cell_script_show(&s, &id, "out_type").await
}
async fn in_data(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    cell_data_show(&s, &id, true).await
}
async fn out_data(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    cell_data_show(&s, &id, false).await
}
async fn addr_dao(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    address_tx_list(s, id, q, "dao").await
}
async fn addr_udt(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    address_tx_list(s, id, q, "udt").await
}
async fn addr_pending(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    address_tx_list(s, id, q, "pending").await
}
async fn addr_normal(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    address_tx_list(s, id, q, "normal").await
}
async fn live_cells(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    address_cells(s, id, q, true).await
}
async fn deployed_cells_h(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    address_cells(s, id, q, false).await
}
async fn sudt_list(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    udt_list(s, q, "sudt").await
}
async fn xudt_list(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    udt_list(s, q, "xudt").await
}
async fn all_list(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    udt_list(s, q, "all").await
}
async fn omiga_list(State(s): State<AppState>, Query(q): Query<Q>) -> Response {
    udt_list(s, q, "omiga").await
}
async fn sudt_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    udt_show_h(s, id, "sudt").await
}
async fn xudt_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    udt_show_h(s, id, "xudt").await
}
async fn all_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    udt_show_h(s, id, "all").await
}
async fn omiga_show(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    udt_show_h(s, id, "omiga").await
}
async fn sudt_csv(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    udt_csv_generic(s, id, "udt_transactions.csv").await
}
async fn xudt_csv(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    udt_csv_generic(s, id, "xudt_transactions.csv").await
}
async fn omiga_csv(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    udt_csv_generic(s, id, "inscription_transactions.csv").await
}

// ---------- router ----------
pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/blocks", get(blocks_index))
        .route("/blocks/download_csv", get(blocks_csv))
        .route("/blocks/{id}", get(blocks_show))
        .route("/transactions", get(tx_index))
        .route("/transactions/query", post(tx_query))
        .route("/transactions/{id}", get(tx_show))
        .route("/block_transactions/{id}", get(block_txs))
        .route("/addresses/{id}", get(address_show))
        .route("/address_transactions/{id}", get(addr_normal))
        .route(
            "/address_transactions/{id}/download_csv",
            get(address_txs_csv),
        )
        .route("/address_dao_transactions/{id}", get(addr_dao))
        .route("/address_udt_transactions/{id}", get(addr_udt))
        .route("/address_pending_transactions/{id}", get(addr_pending))
        .route("/address_live_cells/{id}", get(live_cells))
        .route("/address_deployed_cells/{id}", get(deployed_cells_h))
        .route("/cell_input_lock_scripts/{id}", get(in_lock))
        .route("/cell_input_type_scripts/{id}", get(in_type))
        .route("/cell_output_lock_scripts/{id}", get(out_lock))
        .route("/cell_output_type_scripts/{id}", get(out_type))
        .route("/cell_input_data/{id}", get(in_data))
        .route("/cell_output_data/{id}", get(out_data))
        .route("/suggest_queries", get(suggest))
        .route("/udt_queries", get(udt_queries))
        .route("/statistics", get(statistics_index))
        .route("/statistics/{id}", get(statistics_show))
        .route("/statistic_info_charts", get(statistic_charts))
        .route("/nets", get(nets_index))
        .route("/nets/{id}", get(nets_show))
        .route("/contracts/{id}", get(contract_show))
        .route("/contract_transactions/{id}", get(contract_txs))
        .route("/contract_transactions/download_csv", get(contract_txs_csv))
        .route("/dao_contract_transactions/{id}", get(dao_contract_txs))
        .route("/dao_depositors", get(dao_depositors))
        .route("/dao_depositors/download_csv", get(dao_depositors_csv))
        .route("/daily_statistics/{id}", get(daily_stat))
        .route("/epoch_statistics/{id}", get(epoch_stat))
        .route("/distribution_data/{id}", get(distribution))
        .route("/monetary_data/{id}", get(monetary))
        .route("/udts", get(sudt_list))
        .route("/udts/download_csv", get(sudt_csv))
        .route(
            "/udts/{id}",
            get(sudt_show).put(udt_update).patch(udt_update),
        )
        .route("/udts/{id}/holder_allocation", get(udt_holder_alloc))
        .route("/xudts", get(xudt_list))
        .route("/xudts/download_csv", get(xudt_csv))
        .route("/xudts/snapshot", get(xudt_snapshot))
        .route("/xudts/{id}", get(xudt_show))
        .route("/fungible_tokens", get(all_list))
        .route("/fungible_tokens/download_csv", get(sudt_csv))
        .route("/fungible_tokens/{id}", get(all_show))
        .route("/omiga_inscriptions", get(omiga_list))
        .route("/omiga_inscriptions/download_csv", get(omiga_csv))
        .route("/omiga_inscriptions/{id}", get(omiga_show))
        .route("/udt_transactions/{id}", get(udt_txs_show))
        .route(
            "/udt_verifications/{id}",
            put(udt_verification_update).patch(udt_verification_update),
        )
}
pub fn v1_skip_router() -> Router<AppState> {
    Router::new()
        .route("/market_data", get(market_index))
        .route("/market_data/{id}", get(market_show))
        .route("/external/stats/{id}", get(external_stats))
}
