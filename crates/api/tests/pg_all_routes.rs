//! Per-route PG integration test: hits every active V1/V2 route against the seeded
//! PostgreSQL DB with wiremock external services. Run with:
//!   scripts/setup-test-db.sh
//!   TEST_DATABASE_URL='postgres://postgres@127.0.0.1:55432/ckb_explorer_test?host=/tmp' \
//!     cargo test -p ckb-explorer-api --test pg_all_routes -- --ignored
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
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"jsonrpc":"2.0","id":1,"result":result})),
        )
        .mount(&s)
        .await;
    s
}
const BLOCK_HASH: &str = "0xabababababababababababababababababababababababababababababababab";
const TX_HASH: &str = "0xcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
const TYPE_HASH: &str = "0x1111111111111111111111111111111111111111111111111111111111111111";
const LOCK_HASH: &str = "0xeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const SEED_ADDR: &str =
    "ckb1qzda0cr08m85hc8jlnfp3zer7xulejywt49kt2rr0vthywaa50xwsqwpjry5z4tur6f5t7rq0s3g72aup40k9qy0h";
const BTC_ADDR: &str = "bc1qseedaddress000000000000000000000000";

fn v1(method: &str, uri: &str, body: Option<&str>) -> Request<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/vnd.api+json")
        .header("accept", "application/vnd.api+json");
    let body = match body {
        Some(s) => Body::from(s.to_string()),
        None => Body::empty(),
    };
    if method == "POST" || method == "PUT" || method == "PATCH" {
        b = b.header("content-type", "application/vnd.api+json");
    }
    b.body(body).unwrap()
}
fn v2(method: &str, uri: &str, body: Option<&str>, jwt: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    if let Some(j) = jwt {
        b = b.header("authorization", format!("Bearer {j}"));
    }
    b.body(match body {
        Some(s) => Body::from(s.to_string()),
        None => Body::empty(),
    })
    .unwrap()
}
async fn status_and_text(app: &axum::Router, req: Request<Body>) -> (StatusCode, String) {
    let r = app.clone().oneshot(req).await.unwrap();
    let s = r.status();
    let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    (s, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL with seeded PG (scripts/setup-test-db.sh)"]
async fn all_routes_against_seeded_pg() {
    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL required");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect(&url)
        .await
        .expect("connect pg");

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
    let ckb_server = rpc_server(json!({"version":"0.110.0","node_id":"QmMock","addresses":["127.0.0.1:8115"],"active":true})).await;

    let mailer = Arc::new(CapturingMailer::default());
    let mut state = AppState::for_tests(Some(pool));
    state.das = Arc::new(HttpExternal::with_url(das_server.uri()));
    state.btc = Arc::new(HttpExternal::with_url(btc_server.uri()));
    state.cota = Arc::new(HttpExternal::with_url(cota_server.uri()));
    state.fiber = Arc::new(HttpExternal::with_url(fiber_server.uri()));
    state.ssri = Arc::new(HttpExternal::with_url(ssri_server.uri()));
    state.ckb_rpc = Arc::new(HttpExternal::with_url(ckb_server.uri()));
    state.mailer = mailer.clone();
    let app = build_router(state);

    // login for portfolio JWT
    let req = v2(
        "POST",
        "/api/v2/portfolio/sessions",
        Some(&format!(
            r#"{{"address":"{SEED_ADDR}","message":"aabb","signature":"ccdd"}}"#
        )),
        None,
    );
    let (s, text) = status_and_text(&app, req).await;
    assert_eq!(s, StatusCode::OK, "sessions login: {text}");
    let jwt_val: serde_json::Value = serde_json::from_str(&text).unwrap();
    let jwt = jwt_val["jwt"].as_str().expect("jwt").to_string();

    let failures: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    let check = |label: &str, got: StatusCode, want: StatusCode, body: &str| {
        if got != want {
            failures
                .borrow_mut()
                .push(format!("{label}: got {got}, want {want}, body={body}"));
        }
    };

    // root & static (no V1 headers)
    for (uri, want) in [
        ("/", 200),
        ("/api_doc.html", 200),
        ("/robots.txt", 200),
        ("/maintenance.json", 200),
        ("/definitely-not-here", 404),
    ] {
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let (s, body) = status_and_text(&app, req).await;
        check(uri, s, StatusCode::from_u16(want).unwrap(), &body);
    }

    let v1_gets: Vec<String> = vec![
        "/api/v1/blocks?page=1&page_size=10".into(),
        "/api/v1/blocks/1".into(),
        format!("/api/v1/blocks/{BLOCK_HASH}"),
        "/api/v1/blocks/download_csv".into(),
        "/api/v1/transactions?page=1&page_size=10".into(),
        format!("/api/v1/transactions/{TX_HASH}"),
        "/api/v1/block_transactions/1".into(),
        format!("/api/v1/addresses/{LOCK_HASH}"),
        format!("/api/v1/address_transactions/{LOCK_HASH}"),
        format!("/api/v1/address_transactions/{LOCK_HASH}/download_csv"),
        format!("/api/v1/address_dao_transactions/{LOCK_HASH}"),
        format!("/api/v1/address_udt_transactions/{LOCK_HASH}"),
        format!("/api/v1/address_pending_transactions/{LOCK_HASH}"),
        format!("/api/v1/address_live_cells/{LOCK_HASH}"),
        format!("/api/v1/address_deployed_cells/{LOCK_HASH}"),
        "/api/v1/cell_input_lock_scripts/1".into(),
        "/api/v1/cell_input_type_scripts/1".into(),
        "/api/v1/cell_output_lock_scripts/1".into(),
        "/api/v1/cell_output_type_scripts/1".into(),
        "/api/v1/cell_input_data/1".into(),
        "/api/v1/cell_output_data/1".into(),
        "/api/v1/suggest_queries?q=1".into(),
        format!("/api/v1/udt_queries?q={TYPE_HASH}"),
        "/api/v1/statistics".into(),
        "/api/v1/statistics/tip_block_number".into(),
        "/api/v1/statistic_info_charts".into(),
        "/api/v1/nets".into(),
        "/api/v1/nets/version".into(),
        "/api/v1/contracts/Nervos%20DAO".into(),
        "/api/v1/contract_transactions/download_csv".into(),
        format!("/api/v1/contract_transactions/{TYPE_HASH}"),
        "/api/v1/dao_contract_transactions/1".into(),
        "/api/v1/dao_depositors".into(),
        "/api/v1/dao_depositors/download_csv".into(),
        "/api/v1/daily_statistics/1700000000?indicator=transactions_count".into(),
        "/api/v1/epoch_statistics/0?indicator=difficulty".into(),
        "/api/v1/distribution_data/1?indicator=address_balance_distribution-average_block_time-miner_address_distribution".into(),
        "/api/v1/monetary_data/1?indicator=nominal_apc20-nominal_inflation_rate-real_inflation_rate".into(),
        "/api/v1/udts?page=1&page_size=10".into(),
        format!("/api/v1/udts/{TYPE_HASH}"),
        format!("/api/v1/udts/{TYPE_HASH}/holder_allocation"),
        format!("/api/v1/udts/download_csv?id={TYPE_HASH}"),
        "/api/v1/xudts?page=1&page_size=10".into(),
        format!("/api/v1/xudts/{TYPE_HASH}"),
        format!("/api/v1/xudts/download_csv?id={TYPE_HASH}"),
        format!("/api/v1/xudts/snapshot?id={TYPE_HASH}&number=1"),
        format!("/api/v1/xudts/snapshot?id={TYPE_HASH}&number=1&format=json"),
        "/api/v1/fungible_tokens?page=1&page_size=10".into(),
        format!("/api/v1/fungible_tokens/{TYPE_HASH}"),
        format!("/api/v1/fungible_tokens/download_csv?id={TYPE_HASH}"),
        "/api/v1/omiga_inscriptions?page=1&page_size=10".into(),
        format!("/api/v1/omiga_inscriptions/{TYPE_HASH}"),
        format!("/api/v1/omiga_inscriptions/download_csv?id={TYPE_HASH}"),
        format!("/api/v1/udt_transactions/{TYPE_HASH}"),
    ];
    for uri in &v1_gets {
        let (s, body) = status_and_text(&app, v1("GET", uri, None)).await;
        check(uri, s, StatusCode::OK, &body);
    }
    // V1 skip-header routes
    for uri in [
        "/api/v1/market_data",
        "/api/v1/market_data/total_supply",
        "/api/v1/external/stats/tip_block_number",
    ] {
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let (s, body) = status_and_text(&app, req).await;
        check(uri, s, StatusCode::OK, &body);
    }
    // V1 writes
    {
        let (s, body) = status_and_text(
            &app,
            v1(
                "POST",
                "/api/v1/transactions/query",
                Some(&format!(r#"{{"address":"{SEED_ADDR}"}}"#)),
            ),
        )
        .await;
        check("POST tx query", s, StatusCode::OK, &body);
    }
    {
        let (s, body) = status_and_text(
            &app,
            v1(
                "PUT",
                &format!("/api/v1/udts/{TYPE_HASH}"),
                Some(r#"{"token":"123456","description":"updated desc"}"#),
            ),
        )
        .await;
        check("PUT udts", s, StatusCode::OK, &body);
    }
    {
        let (s, body) = status_and_text(
            &app,
            v1(
                "PUT",
                &format!("/api/v1/udt_verifications/{TYPE_HASH}"),
                None,
            ),
        )
        .await;
        check("PUT udt_verifications", s, StatusCode::OK, &body);
        let sent = mailer.sent.lock().unwrap().clone();
        if sent.is_empty() {
            failures
                .borrow_mut()
                .push("mailer: expected a captured verification email".into());
        } else if sent[0].0 != "owner@example.com" {
            failures
                .borrow_mut()
                .push(format!("mailer: unexpected recipient {:?}", sent[0]));
        }
    }

    let v2_gets: Vec<String> = vec![
        "/api/v2/ckb_transactions?page=1&page_size=10".into(),
        format!("/api/v2/ckb_transactions/{TX_HASH}"),
        format!("/api/v2/ckb_transactions/{TX_HASH}/details"),
        format!("/api/v2/ckb_transactions/{TX_HASH}/display_inputs?page=1&page_size=10"),
        format!("/api/v2/ckb_transactions/{TX_HASH}/display_outputs?page=1&page_size=10"),
        format!("/api/v2/ckb_transactions/{TX_HASH}/rgb_digest"),
        format!("/api/v2/transactions/{TX_HASH}/raw"),
        format!("/api/v2/transactions/{TX_HASH}/details"),
        "/api/v2/pending_transactions?page=1&page_size=10".into(),
        "/api/v2/pending_transactions/count".into(),
        "/api/v2/monitors/daily_statistics?page=1&page_size=10".into(),
        "/api/v2/nft/collections?page=1&page_size=10".into(),
        "/api/v2/nft/collections/1".into(),
        "/api/v2/nft/collections/1/holders?page=1&page_size=10".into(),
        "/api/v2/nft/collections/1/items?page=1&page_size=10".into(),
        "/api/v2/nft/collections/1/items/1".into(),
        "/api/v2/nft/collections/1/items/1/transfers?page=1&page_size=10".into(),
        "/api/v2/nft/collections/1/items/1/transfers/1".into(),
        "/api/v2/nft/collections/1/transfers?page=1&page_size=10".into(),
        "/api/v2/nft/items?page=1&page_size=10".into(),
        "/api/v2/nft/items/1".into(),
        "/api/v2/nft/items/1/transfers?page=1&page_size=10".into(),
        "/api/v2/nft/items/1/transfers/1".into(),
        "/api/v2/nft/transfers?page=1&page_size=10".into(),
        "/api/v2/nft/transfers/1".into(),
        "/api/v2/nft/transfers/download_csv".into(),
        "/api/v2/nft/cota/nft_classes?page=1&page_size=10".into(),
        "/api/v2/nft/cota/nft_classes/1/tokens?page=1&page_size=10".into(),
        "/api/v2/nft/cota/nft_classes/1/tokens/1/claimed?lock_script=0x00".into(),
        "/api/v2/nft/cota/nft_classes/1/tokens/1/sender?lock_script=0x00".into(),
        "/api/v2/nft/cota/transactions?page=1&page_size=10".into(),
        format!("/api/v2/nft/cota/issuers/{SEED_ADDR}"),
        format!("/api/v2/nft/cota/issuers/{SEED_ADDR}/minted"),
        "/api/v2/dao_events?page=1&page_size=10".into(),
        "/api/v2/scripts?page=1&page_size=10".into(),
        format!("/api/v2/scripts/general_info?code_hash={TYPE_HASH}&hash_type=type"),
        format!("/api/v2/scripts/ckb_transactions?code_hash={TYPE_HASH}&hash_type=type&page=1&page_size=10"),
        format!("/api/v2/scripts/deployed_cells?code_hash={TYPE_HASH}&hash_type=type&page=1&page_size=10"),
        format!("/api/v2/scripts/referring_cells?code_hash={TYPE_HASH}&hash_type=type&page=1&page_size=10"),
        "/api/v2/blocks/ckb_node_versions".into(),
        "/api/v2/blocks/by_epoch?epoch=0".into(),
        "/api/v2/statistics/transaction_fees".into(),
        "/api/v2/statistics/contract_resource_distributed".into(),
        "/api/v2/rgb_transactions?page=1&page_size=10".into(),
        "/api/v2/bitcoin_statistics?page=1&page_size=10".into(),
        format!("/api/v2/bitcoin_addresses/{BTC_ADDR}"),
        format!("/api/v2/bitcoin_addresses/{BTC_ADDR}/rgb_cells?page=1&page_size=10"),
        format!("/api/v2/bitcoin_addresses/{BTC_ADDR}/udt_accounts"),
        "/api/v2/rgb_live_cells?page=1&page_size=10".into(),
        "/api/v2/udt_hourly_statistics?page=1&page_size=10".into(),
        "/api/v2/udt_hourly_statistics/1".into(),
        "/api/v2/rgb_assets_statistics?page=1&page_size=10".into(),
        format!("/api/v2/rgb_top_holders/{TYPE_HASH}"),
        "/api/v2/fiber/peers?page=1&page_size=10".into(),
        "/api/v2/fiber/peers/peer-seed-1".into(),
        "/api/v2/fiber/channels/channel-seed-1".into(),
        "/api/v2/fiber/graph_nodes?page=1&page_size=10".into(),
        "/api/v2/fiber/graph_nodes/node-seed-1".into(),
        "/api/v2/fiber/graph_nodes/addresses".into(),
        "/api/v2/fiber/graph_nodes/node-seed-1/graph_channels?page=1&page_size=10".into(),
        "/api/v2/fiber/graph_nodes/node-seed-1/transactions?page=1&page_size=10".into(),
        "/api/v2/fiber/graph_channels?page=1&page_size=10".into(),
        "/api/v2/fiber/statistics".into(),
        "/api/v2/fiber/statistics/1".into(),
    ];
    for uri in &v2_gets {
        let (s, body) = status_and_text(&app, v2("GET", uri, None, None)).await;
        check(uri, s, StatusCode::OK, &body);
    }
    // V2 external POSTs (mocked)
    {
        let (s, body) = status_and_text(
            &app,
            v2(
                "POST",
                "/api/v2/das_accounts",
                Some(&format!(r#"{{"addresses":["{SEED_ADDR}"]}}"#)),
                None,
            ),
        )
        .await;
        check("POST das_accounts", s, StatusCode::OK, &body);
        if !body.contains("seed.test") {
            failures
                .borrow_mut()
                .push(format!("das_accounts body missing mock account: {body}"));
        }
    }
    {
        let (s, body) = status_and_text(
            &app,
            v2(
                "POST",
                "/api/v2/bitcoin_transactions",
                Some(r#"{"txids":["abc123"]}"#),
                None,
            ),
        )
        .await;
        check("POST bitcoin_transactions", s, StatusCode::OK, &body);
        if !body.contains("abc123") {
            failures.borrow_mut().push(format!(
                "bitcoin_transactions body missing mock txid: {body}"
            ));
        }
    }
    {
        let (s, body) = status_and_text(
            &app,
            v2(
                "POST",
                "/api/v2/fiber/peers",
                Some(r#"{"peer_id":"new-peer","address":"127.0.0.1:8227"}"#),
                None,
            ),
        )
        .await;
        check("POST fiber peers", s, StatusCode::OK, &body);
    }
    // Portfolio (JWT)
    for uri in [
        "/api/v2/portfolio/statistics",
        "/api/v2/portfolio/udt_accounts",
        "/api/v2/portfolio/ckb_transactions?page=1&page_size=10",
        "/api/v2/portfolio/ckb_transactions/download_csv",
    ] {
        let (s, body) = status_and_text(&app, v2("GET", uri, None, Some(&jwt))).await;
        check(uri, s, StatusCode::OK, &body);
    }
    {
        let (s, body) = status_and_text(
            &app,
            v2(
                "POST",
                "/api/v2/portfolio/addresses",
                Some(&format!(r#"{{"addresses":["{SEED_ADDR}"]}}"#)),
                Some(&jwt),
            ),
        )
        .await;
        check("POST portfolio addresses", s, StatusCode::NO_CONTENT, &body);
    }
    {
        let (s, body) = status_and_text(
            &app,
            v2(
                "PUT",
                "/api/v2/portfolio/user",
                Some(r#"{"name":"New Name"}"#),
                Some(&jwt),
            ),
        )
        .await;
        check("PUT portfolio user", s, StatusCode::NO_CONTENT, &body);
    }

    let failures = failures.borrow();
    assert!(
        failures.is_empty(),
        "{} route failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
