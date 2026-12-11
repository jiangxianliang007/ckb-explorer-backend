//! Legacy serializer shaping. V1: most numeric attributes are JSON strings (`.to_s`).
use crate::http::{get_i64, get_str, str_map};
use serde_json::{Map, Value};

fn pick(m: &Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
    let mut out = Map::new();
    for k in keys {
        out.insert((*k).into(), m.get(*k).cloned().unwrap_or(Value::Null));
    }
    out
}
fn sfield(m: &Map<String, Value>, k: &str) -> Value {
    match m.get(k) {
        Some(Value::String(x)) => Value::String(x.clone()),
        Some(Value::Number(n)) => Value::String(n.to_string()),
        Some(Value::Null) | None => Value::String("0".into()),
        Some(v) => v.clone(),
    }
}
fn add_big(a: &Map<String, Value>, x: &str, y: &str) -> String {
    let p = |k: &str| get_str(a, k).parse::<i128>().unwrap_or(0);
    (p(x) + p(y)).to_string()
}

pub fn block_attrs(
    m: &Map<String, Value>,
    largest_block_size: Value,
    max_block_cycles: Value,
) -> Value {
    let mut a = pick(
        m,
        &[
            "block_hash",
            "uncle_block_hashes",
            "miner_hash",
            "transactions_root",
            "reward_status",
            "received_tx_fee_status",
            "miner_message",
        ],
    );
    for k in [
        "number",
        "start_number",
        "length",
        "version",
        "proposals_count",
        "uncles_count",
        "timestamp",
        "reward",
        "cell_consumed",
        "total_transaction_fee",
        "total_cell_capacity",
        "received_tx_fee",
        "epoch",
        "block_index_in_epoch",
        "nonce",
        "difficulty",
    ] {
        a.insert(
            k.into(),
            sfield(
                m,
                if k == "block_index_in_epoch" {
                    "block_index_in_epoch"
                } else {
                    k
                },
            ),
        );
    }
    a.insert(
        "transactions_count".into(),
        sfield(m, "ckb_transactions_count"),
    );
    a.insert(
        "miner_reward".into(),
        Value::String(add_big(m, "received_tx_fee", "reward")),
    );
    a.insert(
        "size".into(),
        m.get("block_size").cloned().unwrap_or(Value::Null),
    );
    a.insert("largest_block_in_epoch".into(), largest_block_size.clone());
    a.insert("largest_block".into(), largest_block_size);
    a.insert(
        "cycles".into(),
        m.get("cycles").cloned().unwrap_or(Value::Null),
    );
    a.insert("max_cycles_in_epoch".into(), max_block_cycles.clone());
    a.insert("max_cycles".into(), max_block_cycles);
    Value::Object(a)
}

pub fn block_list_attrs(m: &Map<String, Value>) -> Value {
    serde_json::json!({
        "miner_hash": m.get("miner_hash").cloned().unwrap_or(Value::Null),
        "number": sfield(m, "number"), "timestamp": sfield(m, "timestamp"),
        "reward": sfield(m, "reward"), "transactions_count": sfield(m, "ckb_transactions_count"),
        "live_cell_changes": sfield(m, "live_cell_changes"),
    })
}

#[allow(clippy::too_many_arguments)]
pub fn tx_attrs(
    m: &Map<String, Value>,
    detail: bool,
    inputs: Value,
    outputs: Value,
    witnesses: Value,
    cell_deps: Value,
    header_deps: Value,
    is_rgb: bool,
    is_btc_time: bool,
    rgb_txid: Value,
    rgb_step: Value,
) -> Value {
    let mut a = pick(m, &["is_cellbase", "tx_status"]);
    a.insert(
        "transaction_hash".into(),
        m.get("tx_hash").cloned().unwrap_or(Value::Null),
    );
    for k in [
        "transaction_fee",
        "block_number",
        "block_timestamp",
        "version",
    ] {
        a.insert(k.into(), sfield(m, k));
    }
    if detail {
        a.insert("witnesses".into(), witnesses);
        a.insert("cell_deps".into(), cell_deps);
        a.insert("header_deps".into(), header_deps);
        a.insert("detailed_message".into(), Value::Null);
        a.insert(
            "bytes".into(),
            m.get("bytes").cloned().unwrap_or(Value::Null),
        );
        a.insert(
            "cycles".into(),
            m.get("cycles").cloned().unwrap_or(Value::Null),
        );
        a.insert("is_rgb_transaction".into(), Value::Bool(is_rgb));
        a.insert("is_btc_time_lock".into(), Value::Bool(is_btc_time));
        a.insert("rgb_txid".into(), rgb_txid);
        a.insert("rgb_transfer_step".into(), rgb_step);
    } else {
        a.insert("is_rgb_transaction".into(), Value::Bool(is_rgb));
        a.insert("is_btc_time_lock".into(), Value::Bool(is_btc_time));
        a.insert("rgb_txid".into(), rgb_txid);
        a.insert("rgb_transfer_step".into(), rgb_step);
    }
    a.insert("display_inputs".into(), inputs);
    a.insert("display_outputs".into(), outputs);
    Value::Object(a)
}

pub fn address_attrs(
    m: &Map<String, Value>,
    udt_accounts: Value,
    is_special: bool,
    special_address: Option<Value>,
    bitcoin_address_hash: Value,
    lock_script: Value,
) -> Value {
    let mut a = pick(m, &["lock_info"]);
    a.insert(
        "address_hash".into(),
        m.get("address_hash").cloned().unwrap_or(Value::Null),
    );
    a.insert("balance".into(), sfield(m, "balance"));
    a.insert(
        "transactions_count".into(),
        sfield(m, "ckb_transactions_count"),
    );
    a.insert("dao_deposit".into(), sfield(m, "dao_deposit"));
    a.insert("interest".into(), sfield(m, "interest"));
    a.insert("is_special".into(), Value::String(is_special.to_string()));
    if is_special {
        a.insert(
            "special_address".into(),
            special_address.unwrap_or(Value::Null),
        );
    }
    a.insert("live_cells_count".into(), sfield(m, "live_cells_count"));
    a.insert("mined_blocks_count".into(), sfield(m, "mined_blocks_count"));
    a.insert(
        "average_deposit_time".into(),
        sfield(m, "average_deposit_time"),
    );
    a.insert("udt_accounts".into(), udt_accounts);
    a.insert("lock_script".into(), lock_script);
    let interest: i128 = get_str(m, "interest").parse().unwrap_or(0);
    let unclaimed: i128 = get_str(m, "unclaimed_compensation").parse().unwrap_or(0);
    a.insert(
        "dao_compensation".into(),
        Value::String((interest + unclaimed).to_string()),
    );
    a.insert("balance_occupied".into(), sfield(m, "balance_occupied"));
    a.insert("bitcoin_address_hash".into(), bitcoin_address_hash);
    Value::Object(a)
}

pub fn udt_attrs(m: &Map<String, Value>) -> Value {
    let mut a = pick(
        m,
        &[
            "symbol",
            "full_name",
            "icon_file",
            "published",
            "description",
            "type_hash",
            "type_script",
            "issuer_address",
            "udt_type",
            "operator_website",
        ],
    );
    if let Some(v) = m.get("udt_type").cloned() {
        if let Some(mapped) = enum_name("udt_type", &v) {
            a.insert("udt_type".into(), mapped);
        }
    }
    a.insert("email".into(), Value::Null);
    a.insert("total_amount".into(), sfield(m, "total_amount"));
    a.insert("addresses_count".into(), sfield(m, "addresses_count"));
    a.insert("decimal".into(), sfield(m, "decimal"));
    a.insert("block_timestamp".into(), sfield(m, "block_timestamp"));
    a.insert("holders_count".into(), sfield(m, "addresses_count"));
    Value::Object(a)
}

pub fn enum_name(col: &str, v: &Value) -> Option<Value> {
    let n: i64 = match v {
        Value::Number(x) => x.as_i64()?,
        Value::String(s) => s.parse().ok()?,
        _ => return None,
    };
    let name = match col {
        "udt_type" => [
            "sudt",
            "m_nft_token",
            "nrc_721_token",
            "spore_cell",
            "omiga_inscription",
            "xudt",
            "xudt_compatible",
            "did_cell",
            "ssri",
        ]
        .get(n as usize),
        "cell_type" => [
            "normal",
            "nervos_dao_deposit",
            "nervos_dao_withdrawing",
            "udt",
            "m_nft_issuer",
            "m_nft_class",
            "m_nft_token",
            "nrc_721_token",
            "nrc_721_factory",
            "cota_registry",
            "cota_regular",
            "spore_cluster",
            "spore_cell",
            "omiga_inscription_info",
            "omiga_inscription",
            "xudt",
            "unique_cell",
            "xudt_compatible",
            "did_cell",
            "stablepp_pool",
            "ssri",
        ]
        .get(n as usize),
        "action" => ["normal", "mint", "destruction"].get(n as usize),
        "event_type" => match n {
            0 => Some(&"deposit_to_dao"),
            2 => Some(&"withdraw_from_dao"),
            3 => Some(&"issue_interest"),
            _ => None,
        },
        "mint_status" => ["minting", "closed", "rebase_start"].get(n as usize),
        "status" => ["live", "dead", "pending", "rejected"].get(n as usize),
        _ => None,
    }?;
    Some(Value::String((*name).to_string()))
}
pub fn map_enums(m: &mut Map<String, Value>) {
    for col in [
        "udt_type",
        "cell_type",
        "action",
        "event_type",
        "mint_status",
        "status",
    ] {
        if let Some(v) = m.get(col).cloned() {
            if let Some(mapped) = enum_name(col, &v) {
                m.insert(col.to_string(), mapped);
            }
        }
    }
}

/// Generic V1 attributes: strip id/soft-delete/timestamps, stringify numbers.
pub fn generic_v1_attrs(m: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    for (k, v) in m {
        if ["id", "created_at", "updated_at", "deleted_at"].contains(&k.as_str()) {
            continue;
        }
        let v = if let Some(mapped) = enum_name(k, v) {
            mapped
        } else {
            match v {
                Value::Number(n) => Value::String(n.to_string()),
                other => other.clone(),
            }
        };
        out.insert(k.clone(), v);
    }
    Value::Object(out)
}

pub fn generic_v2(m: &Map<String, Value>) -> Value {
    let mut out = m.clone();
    out.remove("deleted_at");
    map_enums(&mut out);
    Value::Object(out)
}

pub fn tx_list_attrs(
    m: &Map<String, Value>,
    is_rgb: bool,
    is_btc_time: bool,
    rgb_txid: Value,
    rgb_step: Value,
) -> Value {
    serde_json::json!({
        "transaction_hash": m.get("tx_hash").cloned().unwrap_or(Value::Null),
        "block_number": sfield(m, "block_number"),
        "block_timestamp": sfield(m, "block_timestamp"),
        "capacity_involved": sfield(m, "capacity_involved"),
        "live_cell_changes": sfield(m, "live_cell_changes"),
        "is_rgb_transaction": is_rgb,
        "is_btc_time_lock": is_btc_time,
        "rgb_txid": rgb_txid,
        "rgb_transfer_step": rgb_step,
    })
}

pub fn _unused(_m: &Map<String, Value>) {
    let _ = get_i64(_m, "id");
    let _ = str_map(_m.clone(), &[]);
}
