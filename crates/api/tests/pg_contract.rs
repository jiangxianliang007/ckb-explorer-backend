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
    assert_eq!(a["capacity"], "7000000000");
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
async fn pg_udt_write_and_verification_flow() {
    use ckb_explorer_core::external::Mailer;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct TestMailer {
        sent: Mutex<Vec<(String, String, String)>>,
    }
    #[async_trait::async_trait]
    impl Mailer for TestMailer {
        async fn send_verification(&self, to: &str, token: &str, locale: &str) -> Result<(), String> {
            self.sent
                .lock()
                .unwrap()
                .push((to.to_string(), token.to_string(), locale.to_string()));
            Ok(())
        }
    }

    let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL not set");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .expect("pg connect");
    let mailer = Arc::new(TestMailer::default());
    let mut state = AppState::for_tests(Some(pool.clone()));
    state.mailer = mailer.clone();
    let app = build_router(state);

    let sudt_th = "0x9999999999999999999999999999999999999999999999999999999999999999";
    let xudt_th = "0x8888888888888888888888888888888888888888888888888888888888888888";

    // Clean any leftover test rows from a prior interrupted run
    let _ = sqlx::query("DELETE FROM udt_verifications WHERE udt_id IN (SELECT id FROM udts WHERE type_hash IN ($1, $2))")
        .bind(sudt_th)
        .bind(xudt_th)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM udts WHERE type_hash IN ($1, $2)")
        .bind(sudt_th)
        .bind(xudt_th)
        .execute(&pool)
        .await;

    // Seed an unpublished sUDT without email (udt_type = 0) and an xUDT without email (udt_type = 5)
    let sudt_id: i64 = sqlx::query_scalar(
        "INSERT INTO udts (code_hash, hash_type, args, type_hash, udt_type, published, total_amount, created_at, updated_at) \
         VALUES ('\\x01', 'type', '0x01', $1, 0, false, 0, now(), now()) RETURNING id",
    )
    .bind(sudt_th)
    .fetch_one(&pool)
    .await
    .expect("insert sudt");

    let xudt_id: i64 = sqlx::query_scalar(
        "INSERT INTO udts (code_hash, hash_type, args, type_hash, symbol, full_name, decimal, udt_type, published, total_amount, created_at, updated_at) \
         VALUES ('\\x02', 'type', '0x02', $1, 'ORIG', 'Original XUDT', 8, 5, true, 0, now(), now()) RETURNING id",
    )
    .bind(xudt_th)
    .fetch_one(&pool)
    .await
    .expect("insert xudt");

    let put_v1 = |uri: &str, body: &str, xff: Option<&str>| {
        let mut b = Request::builder()
            .method("PUT")
            .uri(uri)
            .header("content-type", "application/vnd.api+json")
            .header("accept", "application/vnd.api+json");
        if let Some(ip) = xff {
            b = b.header("x-forwarded-for", ip);
        }
        b.body(Body::from(body.to_string())).unwrap()
    };

    // 1. First submit: blank email -> 400 / 1030
    let r = app
        .clone()
        .oneshot(put_v1(&format!("/api/v1/udts/{sudt_th}"), r#"{"symbol":"GWK"}"#, None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(j(r).await[0]["code"], 1030);

    // 2. First submit: invalid email -> 400 / 1030
    let r = app
        .clone()
        .oneshot(put_v1(
            &format!("/api/v1/udts/{sudt_th}"),
            r#"{"symbol":"GWK","email":"not-an-email"}"#,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let v = j(r).await;
    assert_eq!(v[0]["code"], 1030);
    assert!(v[0]["detail"].as_str().unwrap().contains("Not a valid email"));

    // 3. Send verification before email is set -> 400 / 1033
    let r = app
        .clone()
        .oneshot(put_v1(&format!("/api/v1/udt_verifications/{sudt_th}"), "", None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(j(r).await[0]["code"], 1033);

    // 4. Valid first-time sUDT submit persists email + published=true + fields
    let r = app
        .clone()
        .oneshot(put_v1(
            &format!("/api/v1/udts/{sudt_th}"),
            r#"{"symbol":"GWK","full_name":"Godwoken","decimal":"8","description":"v1","operator_website":"https://gwk.test","icon_file":"https://img.test/a.png","email":"author@gwk.test"}"#,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let row: (String, String, i32, bool, String) = sqlx::query_as(
        "SELECT symbol, full_name, decimal, published, email FROM udts WHERE id = $1",
    )
    .bind(sudt_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, ("GWK".into(), "Godwoken".into(), 8, true, "author@gwk.test".into()));

    // 5. Subsequent update before verification record exists -> 404 / 1032
    let r = app
        .clone()
        .oneshot(put_v1(
            &format!("/api/v1/udts/{sudt_th}"),
            r#"{"description":"v2","token":"123456"}"#,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(j(r).await[0]["code"], 1032);

    // 6. Send verification code (zh_CN + X-Forwarded-For) -> 200 "ok", persists sent_at & last_ip
    let r = app
        .clone()
        .oneshot(put_v1(
            &format!("/api/v1/udt_verifications/{sudt_th}?locale=zh_CN"),
            "",
            Some("203.0.113.55, 10.0.0.1"),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let sent = mailer.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "author@gwk.test");
    assert_eq!(sent[0].1.len(), 6);
    assert_eq!(sent[0].2, "zh_CN");
    let token = sent[0].1.clone();
    let stored_ip: Option<String> = sqlx::query_scalar(
        "SELECT host(last_ip) FROM udt_verifications WHERE udt_id = $1",
    )
    .bind(sudt_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_ip.as_deref(), Some("203.0.113.55"));

    // 7. Immediate re-send within 1 minute -> 400 / 1036
    let r = app
        .clone()
        .oneshot(put_v1(&format!("/api/v1/udt_verifications/{sudt_th}"), "", None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(j(r).await[0]["code"], 1036);

    // 8. Missing token -> 400 / 1037
    let r = app
        .clone()
        .oneshot(put_v1(&format!("/api/v1/udts/{sudt_th}"), r#"{"description":"v2"}"#, None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(j(r).await[0]["code"], 1037);

    // 9. Wrong token -> 400 / 1035
    let r = app
        .clone()
        .oneshot(put_v1(
            &format!("/api/v1/udts/{sudt_th}"),
            r#"{"description":"v2","token":"000000999"}"#,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(j(r).await[0]["code"], 1035);

    // 10. Expired token (>10m old) -> 400 / 1034
    sqlx::query("UPDATE udt_verifications SET sent_at = now() - interval '11 minutes' WHERE udt_id = $1")
        .bind(sudt_id)
        .execute(&pool)
        .await
        .unwrap();
    let r = app
        .clone()
        .oneshot(put_v1(
            &format!("/api/v1/udts/{sudt_th}"),
            &format!(r#"{{"description":"v2","token":"{token}"}}"#),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(j(r).await[0]["code"], 1034);

    // 11. Refresh sent_at within 10m -> valid token updates fields WITHOUT overwriting email
    sqlx::query("UPDATE udt_verifications SET sent_at = now() WHERE udt_id = $1")
        .bind(sudt_id)
        .execute(&pool)
        .await
        .unwrap();
    let r = app
        .clone()
        .oneshot(put_v1(
            &format!("/api/v1/udts/{sudt_th}"),
            &format!(r#"{{"description":"v2","email":"hijack@evil.test","token":"{token}"}}"#),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let (desc, email): (String, String) =
        sqlx::query_as("SELECT description, email FROM udts WHERE id = $1")
            .bind(sudt_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(desc, "v2");
    assert_eq!(email, "author@gwk.test");

    // 12. xUDT update must NOT overwrite symbol, full_name, or decimal
    let r = app
        .clone()
        .oneshot(put_v1(
            &format!("/api/v1/udts/{xudt_th}"),
            r#"{"symbol":"HACK","full_name":"Hacked","decimal":18,"description":"xudt desc","operator_website":"https://x.test","email":"x@test.com"}"#,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let xrow: (String, String, i32, String, String) = sqlx::query_as(
        "SELECT symbol, full_name, decimal, description, email FROM udts WHERE id = $1",
    )
    .bind(xudt_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        xrow,
        (
            "ORIG".into(),
            "Original XUDT".into(),
            8,
            "xudt desc".into(),
            "x@test.com".into()
        )
    );

    // Cleanup temporary rows
    let _ = sqlx::query("DELETE FROM udt_verifications WHERE udt_id IN ($1, $2)")
        .bind(sudt_id)
        .bind(xudt_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM udts WHERE id IN ($1, $2)")
        .bind(sudt_id)
        .bind(xudt_id)
        .execute(&pool)
        .await;
}
