//! Wiremock-backed external service tests (no DB): DAS, Bitcoin RPC, CoTA RPC,
//! Fiber RPC, SSRI RPC, CKB RPC (nets), and SMTP capturing mailer.
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use ckb_explorer_api::{build_router, state::AppState};
use ckb_explorer_core::external::{HttpExternal, Mailer};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Default)]
struct CapturingMailer {
    sent: Mutex<Vec<(String, String)>>,
}
#[async_trait::async_trait]
impl Mailer for CapturingMailer {
    async fn send_verification(&self, to: &str, token: &str) -> Result<(), String> {
        self.sent
            .lock()
            .unwrap()
            .push((to.to_string(), token.to_string()));
        Ok(())
    }
}

async fn rpc_server(result: serde_json::Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result})),
        )
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn external_clients_via_mock_servers() {
    // DAS over HTTP GET
    let das_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/account/.*"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"account":"seed.test"})))
        .mount(&das_server)
        .await;
    let btc_server = rpc_server(json!({"txid":"abc123","vin":[]})).await;
    let cota_server = rpc_server(json!(true)).await;
    let fiber_server = rpc_server(json!({})).await;
    let ssri_server = rpc_server(json!("0x54657374546f6b656e")).await;
    let ckb_server =
        rpc_server(json!({"version":"0.110.0","node_id":"QmMock","addresses":[],"active":true}))
            .await;

    let mailer = Arc::new(CapturingMailer::default());
    let mut state = AppState::for_tests(None);
    state.das = Arc::new(HttpExternal::with_url(das_server.uri()));
    state.btc = Arc::new(HttpExternal::with_url(btc_server.uri()));
    state.cota = Arc::new(HttpExternal::with_url(cota_server.uri()));
    state.fiber = Arc::new(HttpExternal::with_url(fiber_server.uri()));
    state.ssri = Arc::new(HttpExternal::with_url(ssri_server.uri()));
    state.ckb_rpc = Arc::new(HttpExternal::with_url(ckb_server.uri()));
    state.mailer = mailer.clone();
    let state = state.clone();
    let app = build_router(state.clone());

    async fn j(resp: axum::response::Response) -> serde_json::Value {
        let b = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null)
    }

    // DAS query
    let req = Request::builder().method("POST").uri("/api/v2/das_accounts")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"addresses":["ckb1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq"]}"#)).unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = j(r).await;
    let key = v.as_object().unwrap().keys().next().cloned().unwrap();
    assert_eq!(v[&key]["account"], "seed.test");

    // Bitcoin raw tx query via RPC mock
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/bitcoin_transactions")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"txids":["abc123"]}"#))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = j(r).await;
    assert_eq!(v["abc123"]["txid"], "abc123");

    // CoTA is_claimed via JSON-RPC mock
    let req = Request::builder()
        .method("GET")
        .uri("/api/v2/nft/cota/nft_classes/1/tokens/2/claimed?lock_script=0x00")
        .body(Body::empty())
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(j(r).await, serde_json::json!(true));

    // Fiber peer create via RPC mock
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/fiber/peers")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"peer_id":"p1","address":"127.0.0.1:8227"}"#))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(j(r).await["peer_id"], "p1");

    // SSRI client direct (mock returns hex "TestToken" for every field call)
    let fields = state
        .ssri
        .fetch_udt_fields(
            "0xabc",
            1,
            json!({"args":"0x00","code_hash":"0x11","hash_type":"type"}),
        )
        .await
        .unwrap();
    assert_eq!(fields["name"], "TestToken");
    assert_eq!(fields["symbol"], "TestToken");

    // CKB local_node_info via nets endpoint (V1 headers required)
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/nets/version")
        .header("content-type", "application/vnd.api+json")
        .header("accept", "application/vnd.api+json")
        .body(Body::empty())
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = j(r).await;
    assert_eq!(v["data"]["attributes"]["version"], "0.110.0");

    // SMTP capturing mailer receives verification mail
    state
        .mailer
        .send_verification("owner@example.com", "tok123")
        .await
        .unwrap();
    let sent = mailer.sent.lock().unwrap().clone();
    assert_eq!(
        sent,
        vec![("owner@example.com".to_string(), "tok123".to_string())]
    );
}
