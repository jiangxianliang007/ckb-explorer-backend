use std::collections::HashMap;
use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub net_mode: String,
    pub loaded_settings_files: Vec<String>,
    pub database_url: Option<String>,
    pub db_max_connections: u32,
    pub db_statement_timeout_ms: u64,
    pub redis_url: Option<String>,
    pub port: u16,
    pub secret_key_base: String,
    pub auth_access_expire: i64,
    pub ckb_node_url: String,
    pub ckb_ws_url: String,
    pub das_indexer_url: String,
    pub cota_aggregator_url: Option<String>,
    pub bitcoin_node_url: Option<String>,
    pub fiber_node_url: Option<String>,
    pub ssri_url: Option<String>,
    pub homepage_block_records_count: i64,
    pub homepage_transactions_records_count: i64,
    pub query_default_limit: i64,
    pub special_addresses: HashMap<String, String>,
    pub multisig_code_hash: Option<String>,
    pub secp_multisig_cell_type_hash: Option<String>,
    pub fiber_funding_code_hash: Option<String>,
    pub btc_time_code_hash: Vec<String>,
    pub rgbpp_code_hash: Vec<String>,
}

fn unquote(v: &str) -> String {
    v.trim().trim_matches('"').trim_matches('\'').to_string()
}

/// Minimal YAML subset parser for the legacy settings files:
/// top-level scalars, `special_addresses:` map, and list values (`key:\n  - "x"`).
pub fn parse_settings(text: &str, cfg: &mut Config) {
    let mut section = "";
    let mut list_key = "";
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            list_key = "";
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim();
                let v = v.trim();
                section = k;
                match k {
                    "multisig_code_hash" if !v.is_empty() => {
                        cfg.multisig_code_hash = Some(unquote(v))
                    }
                    "secp_multisig_cell_type_hash" if !v.is_empty() => {
                        cfg.secp_multisig_cell_type_hash = Some(unquote(v))
                    }
                    "fiber_funding_code_hash" if !v.is_empty() => {
                        let u = unquote(v);
                        if !u.is_empty() {
                            cfg.fiber_funding_code_hash = Some(u);
                        }
                    }
                    "homepage_block_records_count" if !v.is_empty() => {
                        if let Ok(n) = unquote(v).parse::<i64>() {
                            if n > 0 {
                                cfg.homepage_block_records_count = n;
                            }
                        }
                    }
                    "homepage_transactions_records_count" if !v.is_empty() => {
                        if let Ok(n) = unquote(v).parse::<i64>() {
                            if n > 0 {
                                cfg.homepage_transactions_records_count = n;
                            }
                        }
                    }
                    "query_default_limit" if !v.is_empty() => {
                        if let Ok(n) = unquote(v).parse::<i64>() {
                            if n > 0 {
                                cfg.query_default_limit = n;
                            }
                        }
                    }
                    "rgbpp_code_hash" | "btc_time_code_hash" => list_key = k,
                    _ => {}
                }
                if (k == "rgbpp_code_hash" || k == "btc_time_code_hash")
                    && !v.is_empty()
                    && v != "[]"
                {
                    let val = unquote(v.trim_start_matches('[').trim_end_matches(']'));
                    if k == "rgbpp_code_hash" {
                        cfg.rgbpp_code_hash.push(val);
                    } else {
                        cfg.btc_time_code_hash.push(val);
                    }
                }
            }
            continue;
        }
        let t = line.trim();
        if section == "special_addresses" {
            if let Some((k, v)) = t.split_once(':') {
                cfg.special_addresses
                    .insert(k.trim().to_string(), unquote(v.trim()));
            }
        } else if !list_key.is_empty() && t.starts_with('-') {
            let val = unquote(t.trim_start_matches('-').trim());
            if list_key == "rgbpp_code_hash" {
                cfg.rgbpp_code_hash.push(val);
            } else {
                cfg.btc_time_code_hash.push(val);
            }
        }
    }
}

fn load_settings_files(cfg: &mut Config) {
    let mode = cfg.net_mode.clone();
    let rails_env = env::var("RAILS_ENV").unwrap_or_else(|_| "development".into());
    let candidates = [
        "config/settings.yml".to_string(),
        format!("config/settings/{rails_env}.yml"),
        format!("config/settings.{mode}.yml"),
        "../ckb-explorer/config/settings.yml".to_string(),
        format!("../ckb-explorer/config/settings/{rails_env}.yml"),
        format!("../ckb-explorer/config/settings.{mode}.yml"),
    ];
    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            parse_settings(&text, cfg);
            cfg.loaded_settings_files.push(path);
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let net_mode = env::var("CKB_NET_MODE").unwrap_or_else(|_| "mainnet".into());
        let mut cfg = Self {
            net_mode,
            loaded_settings_files: Vec::new(),
            database_url: env::var("DATABASE_URL").ok(),
            db_max_connections: env::var("DB_MAX_CONNECTIONS")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|&n| n > 0)
                .unwrap_or(10),
            db_statement_timeout_ms: env::var("DB_STATEMENT_TIMEOUT_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(15_000),
            redis_url: env::var("REDIS_URL").ok(),
            port: env::var("PORT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(3000),
            secret_key_base: env::var("SECRET_KEY_BASE")
                .unwrap_or_else(|_| "development-secret".to_string()),
            auth_access_expire: env::var("AUTH_ACCESS_EXPIRE")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(1296000),
            ckb_node_url: env::var("CKB_NODE_URL")
                .unwrap_or_else(|_| "http://localhost:8114".to_string()),
            ckb_ws_url: env::var("CKB_WS_URL")
                .unwrap_or_else(|_| "http://localhost:28114".to_string()),
            das_indexer_url: env::var("DAS_INDEXER_URL")
                .unwrap_or_else(|_| "https://indexer-basic.da.systems/v1/".to_string()),
            cota_aggregator_url: env::var("COTA_AGGREGATOR_URL").ok(),
            bitcoin_node_url: env::var("BITCOIN_NODE_URL").ok(),
            fiber_node_url: env::var("FIBER_NODE_URL").ok(),
            ssri_url: env::var("SSRI_URL").ok(),
            homepage_block_records_count: 15,
            homepage_transactions_records_count: 15,
            query_default_limit: 500,
            special_addresses: HashMap::new(),
            multisig_code_hash: None,
            secp_multisig_cell_type_hash: None,
            fiber_funding_code_hash: None,
            btc_time_code_hash: Vec::new(),
            rgbpp_code_hash: Vec::new(),
        };
        load_settings_files(&mut cfg);
        // Legacy Rails allows overriding homepage block count via env.
        if let Ok(v) = env::var("HOMEPAGE_BLOCK_RECORDS_COUNT") {
            if let Ok(n) = v.parse::<i64>() {
                if n > 0 {
                    cfg.homepage_block_records_count = n;
                }
            }
        }
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn base() -> Config {
        Config {
            net_mode: "mainnet".into(),
            loaded_settings_files: Vec::new(),
            database_url: None,
            db_max_connections: 10,
            db_statement_timeout_ms: 15_000,
            redis_url: None,
            port: 3000,
            secret_key_base: String::new(),
            auth_access_expire: 0,
            ckb_node_url: String::new(),
            ckb_ws_url: String::new(),
            das_indexer_url: String::new(),
            cota_aggregator_url: None,
            bitcoin_node_url: None,
            fiber_node_url: None,
            ssri_url: None,
            homepage_block_records_count: 15,
            homepage_transactions_records_count: 15,
            query_default_limit: 500,
            special_addresses: HashMap::new(),
            multisig_code_hash: None,
            secp_multisig_cell_type_hash: None,
            fiber_funding_code_hash: None,
            btc_time_code_hash: Vec::new(),
            rgbpp_code_hash: Vec::new(),
        }
    }
    #[test]
    fn parses_special_and_lists() {
        let mut cfg = base();
        parse_settings("special_addresses:\n  ckb1abc: \"ckb1xyz\"\nother: 1\nrgbpp_code_hash:\n  - \"0xaaa\"\n  - \"0xbbb\"\nbtc_time_code_hash:\n  - \"0xccc\"\nmultisig_code_hash: \"0xddd\"\nhomepage_block_records_count: 20\nquery_default_limit: 500\n", &mut cfg);
        assert_eq!(
            cfg.special_addresses.get("ckb1abc").map(|s| s.as_str()),
            Some("ckb1xyz")
        );
        assert_eq!(cfg.rgbpp_code_hash, vec!["0xaaa", "0xbbb"]);
        assert_eq!(cfg.btc_time_code_hash, vec!["0xccc"]);
        assert_eq!(cfg.multisig_code_hash.as_deref(), Some("0xddd"));
        assert_eq!(cfg.homepage_block_records_count, 20);
        assert_eq!(cfg.query_default_limit, 500);
    }
}
