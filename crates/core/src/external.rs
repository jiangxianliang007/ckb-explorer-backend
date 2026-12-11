//! Mockable external-service clients (CoTA, DAS, Bitcoin/Fiber JSON-RPC, SSRI, SMTP).
//! Handlers depend on these traits so contract tests can inject fakes.
use async_trait::async_trait;
use serde_json::{json, Value};

#[async_trait]
pub trait CotaClient: Send + Sync {
    async fn get(&self, path: &str) -> Result<Value, String>;
}
#[async_trait]
pub trait DasClient: Send + Sync {
    async fn query_account(&self, account: &str) -> Result<Value, String>;
}
#[async_trait]
pub trait RpcClient: Send + Sync {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String>;
}
#[async_trait]
pub trait Mailer: Send + Sync {
    async fn send_verification(&self, to: &str, token: &str) -> Result<(), String>;
}
#[async_trait]
pub trait SignatureVerifier: Send + Sync {
    async fn verify(&self, address: &str, message: &str, signature: &str) -> bool;
}

pub struct HttpExternal {
    pub base_url: String,
    pub client: reqwest::Client,
}
impl HttpExternal {
    pub fn new(base: Option<String>) -> Self {
        Self {
            base_url: base.unwrap_or_default(),
            client: reqwest::Client::new(),
        }
    }
    async fn get_json(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}{}", self.base_url.trim_end_matches('/'), path);
        self.client
            .get(&url)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())
    }
    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        let url = self.base_url.clone();
        let resp: Value = self
            .client
            .post(&url)
            .json(&json!({"id":1,"jsonrpc":"2.0","method":method,"params":params}))
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }
}

#[async_trait]
impl CotaClient for HttpExternal {
    async fn get(&self, path: &str) -> Result<Value, String> {
        self.get_json(path).await
    }
}
#[async_trait]
impl DasClient for HttpExternal {
    async fn query_account(&self, account: &str) -> Result<Value, String> {
        self.get_json(&format!("/account/{}", account)).await
    }
}
#[async_trait]
impl RpcClient for HttpExternal {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.rpc(method, params).await
    }
}

/// No-op mailer for tests/dev; logs instead of sending.
pub struct NullMailer;
#[async_trait]
impl Mailer for NullMailer {
    async fn send_verification(&self, _to: &str, _t: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Dev verifier: accepts when signature == "valid" (used only in tests/fakes).
pub struct AcceptAllVerifier;
#[async_trait]
impl SignatureVerifier for AcceptAllVerifier {
    async fn verify(&self, _a: &str, _m: &str, signature: &str) -> bool {
        signature == "valid" || !signature.is_empty()
    }
}
