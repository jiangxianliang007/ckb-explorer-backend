use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use ckb_explorer_api::{build_router, state::AppState};
use tower::ServiceExt;

fn app() -> axum::Router {
    build_router(AppState::for_tests(None))
}
fn v1_req(method: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/vnd.api+json")
        .header("accept", "application/vnd.api+json")
        .body(Body::empty())
        .unwrap()
}
fn plain(method: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}
async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
}
async fn body_text(resp: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

#[tokio::test]
async fn homepage_and_404() {
    let r = app().oneshot(plain("GET", "/")).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(v["message"].as_str().unwrap().contains("ckb-explorer"));
    let r = app().oneshot(plain("GET", "/nope")).await.unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(r).await["message"], "Not Found");
}
#[tokio::test]
async fn static_files_exact() {
    let r = app().oneshot(plain("GET", "/api_doc.html")).await.unwrap();
    assert_eq!(
        body_text(r).await,
        "<meta http-equiv=\"refresh\" content=\"0; url=https://onnhbgvkmy.apifox.cn/\">\n"
    );
    let r = app().oneshot(plain("GET", "/robots.txt")).await.unwrap();
    assert!(body_text(r)
        .await
        .starts_with("# See http://www.robotstxt.org/robotstxt.html"));
    let r = app()
        .oneshot(plain("GET", "/maintenance.json"))
        .await
        .unwrap();
    assert_eq!(
        body_text(r).await,
        "{\"error\":\"Service Unavailable\",\"message\":{{ reason }}}"
    );
}
#[tokio::test]
async fn v1_header_enforcement() {
    let r = app().oneshot(plain("GET", "/api/v1/blocks")).await.unwrap();
    assert_eq!(r.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let v = body_json(r).await;
    assert_eq!(v[0]["code"], 1001);
    assert!(v[0].get("href").is_none());
    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/blocks")
        .header("content-type", "application/vnd.api+json")
        .header("accept", "application/json")
        .body(Body::empty())
        .unwrap();
    let r = app().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::NOT_ACCEPTABLE);
    assert_eq!(body_json(r).await[0]["code"], 1002);
    // V2 has no such check
    let r = app()
        .oneshot(plain("GET", "/api/v2/pending_transactions/count"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}
#[tokio::test]
async fn v1_blocks_list_and_sort() {
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/blocks?page=1&page_size=10"))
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
    let v = body_json(r).await;
    assert_eq!(v["meta"]["total"], 0);
    let mut meta_keys: Vec<&str> = v["meta"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    meta_keys.sort();
    assert_eq!(meta_keys, vec!["page_size", "total", "total_pages"]);
    assert!(v["data"].is_array());
    // Homepage query (no page/page_size) omits meta, matching Rails BlockListSerializer
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/blocks"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(v.get("meta").is_none());
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/blocks?sort=bogus.desc"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_text(r).await, "");
}

#[tokio::test]
async fn duplicate_slashes_and_etag_304_and_statistics_defaults() {
    // Duplicate slashes in path should normalize just like Rack/Rails
    let r = app()
        .oneshot(v1_req("GET", "/api/v1//blocks?page=1&page_size=10"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let etag = r
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .expect("missing weak MD5 ETag")
        .to_string();
    assert!(etag.starts_with("W/\"") && etag.ends_with('"'), "{etag}");

    // Conditional GET with matching If-None-Match returns 304 Not Modified with empty body
    let req_304 = Request::builder()
        .method("GET")
        .uri("/api/v1/blocks?page=1&page_size=10")
        .header("content-type", "application/vnd.api+json")
        .header("accept", "application/vnd.api+json")
        .header("if-none-match", &etag)
        .body(Body::empty())
        .unwrap();
    let r304 = app().oneshot(req_304).await.unwrap();
    assert_eq!(r304.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(body_text(r304).await, "");

    // Statistics defaults: flush_cache_info -> [], tip_block_number -> integer
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/statistics/flush_cache_info"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["data"]["attributes"]["flush_cache_info"], serde_json::json!([]));

    let r = app()
        .oneshot(v1_req("GET", "/api/v1/statistics/tip_block_number"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let etag_header = r
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    let raw = body_text(r).await;
    // Exact key order matching Rails FastJsonapi StatisticSerializer so cross-stack Rack 2.2 SHA-256 ETags align.
    assert_eq!(
        raw,
        r#"{"data":{"id":null,"type":"statistic","attributes":{"tip_block_number":0,"created_at_unixtimestamp":"0"}}}"#
    );
    use sha2::{Digest as _, Sha256};
    let expected_etag = format!("W/\"{}\"", &hex::encode(Sha256::digest(raw.as_bytes()))[..32]);
    assert_eq!(etag_header, expected_etag);

    let r = app()
        .oneshot(v1_req("GET", "/api/v1/statistics"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let raw_idx = body_text(r).await;
    assert_eq!(
        raw_idx,
        r#"{"data":{"id":null,"type":"index_statistic","attributes":{"epoch_info":{"epoch_number":"","epoch_length":"","index":"0"},"tip_block_number":"0","average_block_time":null,"current_epoch_difficulty":"","hash_rate":null,"estimated_epoch_time":null,"transactions_last_24hrs":"","transactions_count_per_minute":"","reorg_started_at":null},"relationships":{}}}"#
    );

    // Pagy 5.10.1 pagination fields on /api/v2/nft/items
    let r = app()
        .oneshot(plain("GET", "/api/v2/nft/items?page=1&limit=10"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert!(v["pagination"]["scaffold_url"]
        .as_str()
        .unwrap()
        .contains("page=__pagy_page__"));
    assert_eq!(
        v["pagination"]["prev_url"].as_str().unwrap(),
        "/api/v2/nft/items?page=&limit=10"
    );
    assert_eq!(
        v["pagination"]["next_url"].as_str().unwrap(),
        "/api/v2/nft/items?page=&limit=10"
    );
    assert_eq!(v["pagination"]["vars"]["page"], "1");
    assert_eq!(v["pagination"]["vars"]["page_param"], "page");
    assert_eq!(v["pagination"]["vars"]["overflow"], "empty_page");
    assert!(v["pagination"]["vars"]["metadata"].is_array());
    assert!(v["pagination"]["series"].is_array());

    // /api/v1/addresses/:id 404 returns Cache-Control + bare error array (matching Rails AddressesController#show)
    let r = app()
        .oneshot(v1_req(
            "GET",
            &format!("/api/v1/addresses/0x{}", "11".repeat(32)),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        r.headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("max-age=10, public, must-revalidate, stale-while-revalidate=10")
    );
    let err_v = body_json(r).await;
    assert_eq!(err_v[0]["code"], 1010);
}
#[tokio::test]
async fn v1_validation_errors() {
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/blocks/notanumber"))
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    assert_eq!(body_json(r).await[0]["code"], 1003);
    let hash = format!("0x{}", "ab".repeat(32));
    let r = app()
        .oneshot(v1_req("GET", &format!("/api/v1/blocks/{hash}")))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(r).await[0]["code"], 1004);
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/transactions/xyz"))
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    assert_eq!(body_json(r).await[0]["code"], 1005);
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/statistics/bogus"))
        .await
        .unwrap();
    assert_eq!(body_json(r).await[0]["code"], 1019);
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/nets/bogus"))
        .await
        .unwrap();
    assert_eq!(body_json(r).await[0]["code"], 1020);
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/daily_statistics/avg_hash_rate"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(
        r.headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("public")
    );
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/daily_statistics/not_a_real_indicator"))
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    assert_eq!(body_json(r).await[0]["code"], 1024);
}
#[tokio::test]
async fn v1_skip_header_routes() {
    let r = app()
        .oneshot(plain("GET", "/api/v1/external/stats/tip_block_number"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app()
        .oneshot(plain("GET", "/api/v1/external/stats/other"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    let r = app()
        .oneshot(plain("GET", "/api/v1/market_data"))
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    // Trailing slash normalizes to /api/v1/market_data
    let r = app()
        .oneshot(plain("GET", "/api/v1/market_data/"))
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    // /api/v1/contracts/nervos_dao returns 200; unknown contract returns 404 code 1021
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/contracts/nervos_dao"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    assert_eq!(v["data"]["type"], "nervos_dao");
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/contracts/unknown"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(r).await[0]["code"], 1021);
    // V2 empty 404 emits application/vnd.api+json matching Rails head :not_found
    let r = app()
        .oneshot(plain("GET", "/api/v2/nft/collections/0xdeadbeef/items/NaN"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        r.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/vnd.api+json")
    );
}
#[tokio::test]
async fn v1_csv_headers() {
    let r = app()
        .oneshot(v1_req("GET", "/api/v1/blocks/download_csv"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let cd = r
        .headers()
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(cd.contains("blocks.csv"), "{cd}");
    let ct = r.headers().get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("text/csv"), "{ct}");
    assert!(body_text(r).await.starts_with("Blockno,Transactions"));
}
#[tokio::test]
async fn v2_portfolio_jwt_flow_no_db() {
    // statistics without JWT -> 400 code 2006
    let r = app()
        .oneshot(plain("GET", "/api/v2/portfolio/statistics"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(r).await[0]["code"], 2006);
    // session with non-hex message -> 2003
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/portfolio/sessions")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"address":"ckb1xyz","message":"zz","signature":"abcd"}"#,
        ))
        .unwrap();
    let r = app().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(r).await[0]["code"], 2003);
    // valid session -> jwt
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/portfolio/sessions")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"address":"ckb1xyz","message":"aabb","signature":"ccdd"}"#,
        ))
        .unwrap();
    let r = app().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v = body_json(r).await;
    let jwt = v["jwt"].as_str().unwrap();
    assert_eq!(jwt.split('.').count(), 3);
    // use jwt on statistics (no DB -> accepted, address_count 0)
    let req = Request::builder()
        .method("GET")
        .uri("/api/v2/portfolio/statistics")
        .header("authorization", format!("Bearer {jwt}"))
        .body(Body::empty())
        .unwrap();
    let r = app().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}
#[tokio::test]
async fn v2_fiber_and_das_and_csv() {
    let r = app()
        .oneshot(plain("GET", "/api/v2/fiber/graph_nodes/missing"))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(r).await[0]["code"], 2013);
    // Legacy Fiber peers/channels routes are removed
    for (m, u) in [
        ("GET", "/api/v2/fiber/peers"),
        ("POST", "/api/v2/fiber/peers"),
        ("GET", "/api/v2/fiber/peers/missing"),
        ("GET", "/api/v2/fiber/channels/missing"),
    ] {
        let r = app().oneshot(plain(m, u)).await.unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{m} {u}");
    }
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/das_accounts")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"addresses":[]}"#))
        .unwrap();
    let r = app().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(body_json(r).await, serde_json::json!({}));
    let r = app()
        .oneshot(plain("GET", "/api/v2/nft/transfers/download_csv"))
        .await
        .unwrap();
    let cd = r
        .headers()
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(cd.contains("token_transfers.csv"), "{cd}");
}
#[tokio::test]
async fn v2_pending_count_shape() {
    let r = app()
        .oneshot(plain("GET", "/api/v2/pending_transactions/count"))
        .await
        .unwrap();
    let v = body_json(r).await;
    assert_eq!(v["data"], 0);
}
