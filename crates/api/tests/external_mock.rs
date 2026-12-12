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
use wiremock::matchers::{method, path};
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
    // DAS reverse/record over HTTP POST (legacy DasIndexerService)
    let das_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/reverse/record"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"err_no":0,"data":{"account":"seed.test"}})),
        )
        .mount(&das_server)
        .await;
    // Crafted DAS address: full-format payload, args = [0x05] ++ manager(20) ++ owner(20); manager = last 20 bytes
    let das_addr = {
        let mut payload: Vec<u8> = vec![0x00, 0x02];
        payload.extend_from_slice(&[0x11u8; 32]);
        payload.push(0x05);
        payload.extend_from_slice(&[0x22u8; 20]);
        payload.extend_from_slice(&[0x33u8; 20]);
        ckb_explorer_core::external::bech32_encode("ckb", &payload).expect("das address")
    };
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
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/das_accounts")
        .header("content-type", "application/json")
        .body(Body::from(format!(r#"{{"addresses":["{das_addr}"]}}"#)))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = j(r).await;
    let key = v.as_object().unwrap().keys().next().cloned().unwrap();
    assert_eq!(v[&key], "seed.test");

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
        .body(Body::from(format!(
            r#"{{"peer_id":"p1","rpc_listening_addr":"{}"}}"#,
            fiber_server.uri()
        )))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);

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

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn portfolio_sessions_real_signature_verifier() {
    use k256::ecdsa::SigningKey;
    use sha2::Digest as _;
    let sk = SigningKey::from_slice(&[7u8; 32]).unwrap();
    let pubkey = sk.verifying_key().to_sec1_point(true).as_bytes().to_vec();
    let addr = ckb_explorer_core::external::blake160_lock_address(&pubkey, false).expect("address");
    assert!(addr.starts_with("ckt1"), "{addr}");
    let msg = b"portfolio login".to_vec();
    let digest: [u8; 32] = sha2::Sha256::digest(&msg).into();
    let (sig, rec) = sk.sign_prehash_recoverable(&digest);
    let mut sig65 = sig.to_bytes().to_vec();
    sig65.push(if rec.is_y_odd() { 1 } else { 0 });
    let msg_hex = format!("0x{}", hex_lower(&msg));
    let sig_hex = format!("0x{}", hex_lower(&sig65));

    let mut state = AppState::for_tests(None);
    state.verifier = std::sync::Arc::new(ckb_explorer_core::external::CkbSignatureVerifier);
    let app = build_router(state);

    let body = format!(r#"{{"address":"{addr}","message":"{msg_hex}","signature":"{sig_hex}"}}"#);
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/portfolio/sessions")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["jwt"].as_str().unwrap().split('.').count(), 3);

    // tampered signature rejected with legacy code 2004
    let mut bad = sig65.clone();
    bad[0] ^= 0xff;
    let bad_hex = format!("0x{}", hex_lower(&bad));
    let body = format!(r#"{{"address":"{addr}","message":"{msg_hex}","signature":"{bad_hex}"}}"#);
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/portfolio/sessions")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["errors"][0]["code"], 2004);
}

#[tokio::test]
async fn shadow_log_writes_short_circuits_write_endpoints() {
    let mut state = AppState::for_tests(None);
    state.cfg.shadow_log_writes = true;
    let app = build_router(state);
    // DB-writing endpoint: suppressed with 204 (handler would otherwise return 200 JWT)
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/portfolio/sessions")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"address":"ckb1xyz","message":"aabb","signature":"ccdd"}"#,
        ))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    // V1 write endpoint also suppressed (even before header check / DB access)
    let req = Request::builder()
        .method("PUT")
        .uri("/api/v1/udts/0x1111111111111111111111111111111111111111111111111111111111111111")
        .header("content-type", "application/vnd.api+json")
        .header("accept", "application/vnd.api+json")
        .body(Body::from(r#"{"description":"x"}"#))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    // Read-only POST query endpoints are NOT intercepted
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/das_accounts")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"addresses":[]}"#))
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    // GET endpoints unaffected
    let req = Request::builder()
        .method("GET")
        .uri("/api/v2/pending_transactions/count")
        .body(Body::empty())
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}
