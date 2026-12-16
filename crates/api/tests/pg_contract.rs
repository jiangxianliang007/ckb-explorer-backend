//! PG-backed contract tests. Run with:
//!   TEST_DATABASE_URL=postgres://postgres@127.0.0.1:55432/ckb_explorer_test?host=/tmp \
//!     cargo test -p ckb-explorer-api --test pg_contract -- --ignored
//! (DB must be initialized from ../ckb-explorer/db/structure.sql + tests/parity/seed.sql)
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use ckb_explorer_api::{build_router, state::AppState};
use tower::ServiceExt;

async fn app_with_pg() -> Option<axum::Router> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect(&url)
        .await
        .ok()?;
    Some(build_router(AppState::for_tests(Some(pool))))
}
fn v1(uri: &str) -> Request<Body> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .header("content-type", "application/vnd.api+json")
        .header("accept", "application/vnd.api+json")
        .body(Body::empty())
        .unwrap()
}
async fn j(resp: axum::response::Response) -> serde_json::Value {
    let b = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null)
}
const BLOCK_HASH: &str = "0xabababababababababababababababababababababababababababababababab";
const TX_HASH: &str = "0xcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
const TYPE_HASH: &str = "0x1111111111111111111111111111111111111111111111111111111111111111";

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL with seeded PG"]
async fn pg_blocks_and_tx() {
    let Some(app) = app_with_pg().await else {
        panic!("TEST_DATABASE_URL not set");
    };
    let r = app
        .clone()
        .oneshot(v1("/api/v1/blocks?page=1&page_size=10"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(
        r.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/vnd.api+json; charset=utf-8")
    );
    assert_eq!(
        r.headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("max-age=0, private, must-revalidate")
    );
    let v = j(r).await;
    assert_eq!(v["meta"]["total"], 1);
    assert_eq!(v["meta"]["total_pages"], 1);
    assert_eq!(v["meta"]["page_size"], 10);
    assert!(v["meta"].get("is_first_page").is_none());
    assert_eq!(v["data"][0]["type"], "block_list");
    assert_eq!(
        v["data"][0]["attributes"]["miner_hash"],
        "0xeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
    );
    assert_eq!(v["data"][0]["attributes"]["number"], "1"); // stringified
    assert_eq!(v["data"][0]["attributes"]["transactions_count"], "1");
    let r = app
        .clone()
        .oneshot(v1(&format!("/api/v1/blocks/{BLOCK_HASH}")))
        .await
        .unwrap();
    let v = j(r).await;
    assert_eq!(v["data"]["type"], "block");
    assert_eq!(v["data"]["attributes"]["timestamp"], "1700000000000");
    assert_eq!(v["data"]["attributes"]["miner_reward"], "100001000");
    let r = app
        .clone()
        .oneshot(v1(&format!("/api/v1/transactions/{TX_HASH}")))
        .await
        .unwrap();
    let v = j(r).await;
    assert_eq!(v["data"]["type"], "ckb_transaction");
    assert_eq!(v["data"]["attributes"]["transaction_hash"], TX_HASH);
    assert_eq!(v["data"]["attributes"]["block_number"], "1");
    // display_outputs values are stringified (CkbUtils.hash_value_to_s) and INT2 status decodes accurately.
    let outs = v["data"]["attributes"]["display_outputs"]
        .as_array()
        .unwrap();
    assert!(!outs.is_empty());
    assert!(outs[0]["id"].is_string());
    assert!(outs[0]["cell_index"].is_string());
    assert_eq!(outs[0]["status"], "live");
    assert_eq!(outs[0]["consumed_tx_hash"], "");
    let r = app
        .clone()
        .oneshot(v1("/api/v1/transactions"))
        .await
        .unwrap();
    let v = j(r).await;
    assert!(v.get("meta").is_none());
    assert_eq!(v["data"][0]["type"], "ckb_transaction_list");
    let r = app
        .clone()
        .oneshot(v1("/api/v1/transactions?page=1&page_size=10"))
        .await
        .unwrap();
    let v = j(r).await;
    assert_eq!(v["meta"]["total"], 2);
    assert_eq!(v["data"][0]["type"], "ckb_transaction_list");
    let r = app
        .clone()
        .oneshot(v1("/api/v1/statistics"))
        .await
        .unwrap();
    let v = j(r).await;
    assert_eq!(v["data"]["type"], "index_statistic");
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL with seeded PG"]
async fn pg_address_udt_cells() {
    let Some(app) = app_with_pg().await else {
        panic!("TEST_DATABASE_URL not set");
    };
    // address by lock hash
    let lock = format!("0x{}", "ee".repeat(32));
    let r = app
        .clone()
        .oneshot(v1(&format!("/api/v1/addresses/{lock}")))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = j(r).await;
    assert_eq!(v["data"]["attributes"]["balance"], "10000000000");
    assert_eq!(v["data"]["attributes"]["is_special"], "false");
    // address live cells (CellOutputSerializer shape)
    let r = app
        .clone()
        .oneshot(v1(&format!(
            "/api/v1/address_live_cells/{lock}?page=1&page_size=10&sort=capacity.desc"
        )))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = j(r).await;
    let a = &v["data"][0]["attributes"];
    assert_eq!(a["block_number"], "1");
    assert_eq!(a["capacity"], "7000000000.0");
    assert!(a["cell_index"].is_number());
    assert_eq!(a["data"], "0xdeadbeef");
    assert!(a["lock_script"]["code_hash"].is_string());
    assert!(a["tags"].is_array());
    assert_eq!(a["extra_info"]["type"], "ckb");
    assert!(a.get("address_id").is_none());
    assert!(a.get("lock_script_id").is_none());

    // udt by type hash, udt_type enum rendered as string name
    let r = app
        .clone()
        .oneshot(v1(&format!("/api/v1/udts/{TYPE_HASH}")))
        .await
        .unwrap();
    let v = j(r).await;
    assert_eq!(v["data"]["attributes"]["symbol"], "TT");
    assert_eq!(v["data"]["attributes"]["udt_type"], "sudt");
    assert_eq!(v["data"]["attributes"]["decimal"], "8");
    // cell output data
    let r = app
        .clone()
        .oneshot(v1("/api/v1/cell_output_data/1"))
        .await
        .unwrap();
    let v = j(r).await;
    assert_eq!(v["data"]["attributes"]["data"], "0xdeadbeef");
    // suggest by block number
    let r = app
        .clone()
        .oneshot(v1("/api/v1/suggest_queries?q=1"))
        .await
        .unwrap();
    let v = j(r).await;
    assert_eq!(v["data"]["type"], "block");
}

#[tokio::test]
#[ignore = "requires TEST_DATABASE_URL with seeded PG"]
async fn pg_portfolio_flow() {
    let Some(app) = app_with_pg().await else {
        panic!("TEST_DATABASE_URL not set");
    };
    let req = Request::builder().method("POST").uri("/api/v2/portfolio/sessions")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"address":"ckb1qzda0cr08m85hc8jlnfp3zer7xulejywt49kt2rr0vthywaa50xwsqwpjry5z4tur6f5t7rq0s3g72aup40k9qy0h","message":"aabb","signature":"ccdd"}"#)).unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = j(r).await;
    let jwt = v["jwt"].as_str().unwrap().to_string();
    let req = Request::builder()
        .method("GET")
        .uri("/api/v2/portfolio/statistics")
        .header("authorization", format!("Bearer {jwt}"))
        .body(Body::empty())
        .unwrap();
    let r = app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = j(r).await;
    assert_eq!(v["data"]["portfolio_statistic"]["capacity"], "10000000000");
    assert_eq!(v["data"]["portfolio_statistic"]["dao_compensation"], "1100");
}
