use ckb_explorer_core::{cache::Cache, config::Config, db, external::*};
use sqlx::postgres::PgPool;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Config,
    pub pool: Option<PgPool>,
    pub cache: Arc<Cache>,
    pub cota: Arc<dyn CotaClient>,
    pub das: Arc<dyn DasClient>,
    pub btc: Arc<dyn RpcClient>,
    pub fiber: Arc<dyn RpcClient>,
    pub ssri: Arc<dyn RpcClient>,
    pub mailer: Arc<dyn Mailer>,
    pub verifier: Arc<dyn SignatureVerifier>,
}

struct FakeExt;
#[async_trait::async_trait]
impl CotaClient for FakeExt {
    async fn get(&self, _p: &str) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({}))
    }
}
#[async_trait::async_trait]
impl DasClient for FakeExt {
    async fn query_account(&self, _a: &str) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({}))
    }
}
#[async_trait::async_trait]
impl RpcClient for FakeExt {
    async fn call(&self, _m: &str, _p: serde_json::Value) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({}))
    }
}

impl AppState {
    pub async fn from_config(cfg: Config) -> Self {
        let pool = db::connect(&cfg.database_url).await;
        let cache = Arc::new(Cache::new(&cfg.redis_url).await);
        Self {
            cota: Arc::new(HttpExternal::new(cfg.cota_aggregator_url.clone())),
            das: Arc::new(HttpExternal::new(Some(cfg.das_indexer_url.clone()))),
            btc: Arc::new(HttpExternal::new(cfg.bitcoin_node_url.clone())),
            fiber: Arc::new(HttpExternal::new(cfg.fiber_node_url.clone())),
            ssri: Arc::new(HttpExternal::new(cfg.ssri_url.clone())),
            mailer: Arc::new(NullMailer),
            verifier: Arc::new(AcceptAllVerifier),
            cfg,
            pool,
            cache,
        }
    }
    pub fn for_tests(pool: Option<PgPool>) -> Self {
        let fake: Arc<FakeExt> = Arc::new(FakeExt);
        Self {
            cfg: Config::default(),
            pool,
            cache: Arc::new(Cache::memory()),
            cota: fake.clone(),
            das: fake.clone(),
            btc: fake.clone(),
            fiber: fake.clone(),
            ssri: fake.clone(),
            mailer: Arc::new(NullMailer),
            verifier: Arc::new(AcceptAllVerifier),
        }
    }
    pub fn with_clients(
        mut self,
        cota: Arc<dyn CotaClient>,
        das: Arc<dyn DasClient>,
        btc: Arc<dyn RpcClient>,
        fiber: Arc<dyn RpcClient>,
        mailer: Arc<dyn Mailer>,
    ) -> Self {
        self.cota = cota;
        self.das = das;
        self.btc = btc;
        self.fiber = fiber;
        self.mailer = mailer;
        self
    }
}
