use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: Option<String>,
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
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database_url: env::var("DATABASE_URL").ok(),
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
        }
    }
}
