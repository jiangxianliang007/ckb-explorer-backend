# CKB Explorer Rust Rewrite Plan (Phase 0–4)

Date: 2026-12-11  
Reference implementation: `../ckb-explorer` (Ruby 3.1.2 / Rails 7.0.8.7)

## 1. Goal & Scope

Rewrite the CKB Explorer backend in Rust while preserving **100% external API compatibility** (HTTP status codes, headers, JSON schemas/types, error formats, CSV exports, and auth) and **database compatibility** with the existing PostgreSQL schema.

- **In scope**:
  - **Phase 0**: Parity diff test harness & deterministic test database
  - **Phase 1**: HTTP API skeleton & core read-only V1/V2 endpoints
  - **Phase 2**: Remaining ecosystem V1/V2 APIs, write endpoints, auth, and CSV exports
  - **Phase 3**: `blocksyncer` and `poolsyncer` (CKB RPC/WS ingestion & reorg handling)
  - **Phase 4**: Background workers & built-in cron scheduler (retiring Sidekiq, `rufus-scheduler`, and the Ruby runtime)
- **Out of scope**:
  - One-off historical migration rake tasks in `lib/tasks/` (94 files; migrate only tasks still used in active ops)
  - Memcached (see Section 2.3)

---

## 2. Reference Codebase Inventory (`../ckb-explorer`)

### 2.1 Runtime & Data Layer
- **Codebase size**: ~23.9k LOC across `app/`, `lib/`, `config/`, `db/`.
- **5 processes** (`Procfile`): `web` (Puma), `blocksyncer` (`lib/ckb_block_node_processor.rb`), `poolsyncer` (`lib/websocket.rb`), `worker` (Sidekiq), `scheduler` (`lib/scheduler.rb`).
- **PostgreSQL**: 70 tables (including partitioned tables `cell_outputs_{live,dead,pending,rejected}` and `ckb_transactions_{committed,pending,proposed,rejected}`) + 2 materialized views (`average_block_time_by_hour`, `rolling_avg_block_time`). Source of truth: `../ckb-explorer/db/structure.sql`.
- **Redis**: `Rails.cache` (`:redis_cache_store`), `StatisticInfo`, `Rack::Attack`, Sidekiq queues, `kredis`/`redis-objects`.
- **External services**: CKB Node JSON-RPC & WebSocket, DAS Indexer, CoTA Aggregator, Bitcoin Node RPC, Fiber Node RPC, SSRI Indexer, SMTP (UDT verification emails).

### 2.2 Static Files & Frontend
- `../ckb-explorer` is a pure API server (`config.api_only = true`); the React UI lives in `nervosnetwork/ckb-explorer-frontend`.
- `public/` contains only 3 tiny static files: `api_doc.html` (meta refresh redirect), `robots.txt`, and `maintenance.json`.
- `GET /` returns `{"message": "Please read more API info at https://github.com/nervosnetwork/ckb-explorer/"}`.

### 2.3 Memcached Finding
- `Rails.cache` uses **Redis**, not Memcached.
- The only Memcached reference in the repo is `config.action_dispatch.rack_cache` with a `Dalli::Client` in `config/environments/production.rb` (and it is uncertain whether `Rack::Cache` is even active in production given `api_only = true`, raw `Dalli::Client` passed as `metastore`/`entitystore`, and a `MEMCAHED_URL` typo in `docker-compose.yml`).
- **Decision**: Do **not** include Memcached in the Rust rewrite. Preserve all `Cache-Control` / `ETag` response headers and let Nginx/CDN or Redis handle caching if needed.

### 2.4 Existing Test Assets in `../ckb-explorer`
- **Schema**: `db/structure.sql` (155 KB) initializes all tables, partitions, indexes, and materialized views directly via `psql`.
- **Factories**: `test/factories/` (57 FactoryBot definitions covering all domains) and 56 controller test files (`test/controllers/`).
- **VCR Cassettes**: `vcr_fixtures/vcr_cassettes/` (40 files, including `genesis_block.yml` and `blocks/0.yml`..`34.yml`), usable offline via `prepare_node_data(30)` in `test/test_helper.rb`.

---

## 3. Core Strategy: Strangler Fig + Shared DB + Parity Diff

1. **Reuse PostgreSQL schema 1:1** (`../ckb-explorer/db/structure.sql`). No schema changes or data migrations during the rewrite. Rails and Rust share the same PostgreSQL and Redis instances until Ruby is retired in Phase 4.
2. **Contract-first parity testing**: Every migrated endpoint must pass automated HTTP diffing against Rails (status, key headers, strict JSON type & value equality, CSV byte equality).
3. **Read path first, write path second**: Migrate stateless read APIs first, validate with offline parity tests and Nginx shadow traffic, cut over route-by-route, then replace `blocksyncer` and `poolsyncer` with row-by-row DB diff verification.

---

## 4. External Interface Consistency Guardrails

These behaviors in `../ckb-explorer` are easy to break and must be enforced systematically:

| Area | Legacy Rails Behavior | Rust Requirement |
|---|---|---|
| **V1 Headers** | `ApplicationController` requires `Content-Type: application/vnd.api+json` and `Accept: application/vnd.api+json` | Dedicated V1 middleware; **do not** apply to V2 |
| **V1 Wire Format** | `fast_jsonapi` JSON:API envelope (`{ data: { id, type, attributes }, meta, links }`) | Thin JSON:API wrapper structs |
| **V1 Number Types** | Most integer/bigint/decimal fields (`number`, `timestamp`, `reward`, `capacity`, `epoch`, counts) are serialized as **JSON Strings** (`.to_s`) | Match exact JSON type (`"123"` != `123`); match Ruby `BigDecimal#to_s` formatting (no unexpected scientific notation) |
| **V2 Wire Format** | Plain JSON hashes + 15 Jbuilder views (`{ data, meta }` or Pagy pagination) | Endpoint-specific `Serialize` structs matching exact keys & types |
| **Errors & 404s** | `RequestErrorSerializer` (`title`, `detail`, `code`, `status`); invalid `sort` often returns `404` empty body; catch-all unknown route returns `404` `{"message":"Not Found"}` | Map all `Api::V1::Exceptions` / `Api::V2::Exceptions` codes & statuses; preserve empty-body 404s |
| **Pagination & Sort** | V1 uses Kaminari + `TableRecordCount` + `PaginationMetaGenerator`; V2 uses Pagy + `fast_page`; sort aliases e.g. `height` -> `number`, `transactions` -> `ckb_transactions_count` | Implement both pagination formats, parameter validation errors, and sort alias tables |
| **HTTP Caching & CORS** | Controllers emit `Cache-Control` (`public, max-age=..., must-revalidate, stale-while-revalidate=...`) and `ETag`; dynamic partner regex CORS; `Rack::Attack` rate limits | Preserve `Cache-Control`/`ETag` headers and CORS rules (note: verify `portfolio/*` endpoints do not leak auth responses if cached upstream) |
| **Auth & Crypto** | `/api/v2/portfolio/*` uses JWT (`Authorization: Bearer`, signed with `SECRET_KEY_BASE`) + wallet signature verification | Reuse identical `SECRET_KEY_BASE` and JWT claims so existing tokens stay valid |
| **CSV Downloads** | 9 `download_csv` endpoints returning `text/csv; charset=utf-8; header=present` + `Content-Disposition` | Byte-for-byte header & column format parity |
| **DB Conventions** | Partitioned `cell_outputs_*` & `ckb_transactions_*`; `bytea` hashes with `0x` hex prefix; `paranoia` soft deletes (`deleted_at IS NULL`); PG advisory lock `"CkbSyncer"` | Always filter soft-deleted rows where applicable; reuse `"CkbSyncer"` advisory lock to prevent concurrent Ruby/Rust writes |

---

## 5. Target Rust Architecture & Tech Stack

Keep the workspace lean — single binary with subcommands (`ckb-explorer api | blocksyncer | poolsyncer | worker`) backed by 4 library crates (collapsing the 5 legacy `Procfile` processes into 4 roles by merging `scheduler` into `worker`):

```text
ckb-explorer-rust/
├── Cargo.toml                  # workspace
├── crates/
│   ├── core/                   # config (.env + settings.{mainnet,testnet}.yml), PG/Redis pools, CKB/BTC codecs, SQL queries
│   ├── api/                    # Axum router (V1 + V2), middlewares, JSON:API/V2 serializers, JWT, CSV, static files
│   ├── syncer/                 # BlockSyncer (RPC loop + Reorg) & PoolSyncer (CKB WS new_transaction)
│   └── worker/                 # Async background jobs + built-in cron scheduler (replaces Sidekiq + rufus-scheduler)
├── src/main.rs                 # CLI entrypoint
├── tests/parity/               # Diff runner, sidecar server, and deterministic seed.sql
└── docs/
```

**Dependencies (minimal, battle-tested)**:
- **Web**: `axum`, `tower-http` (CORS, tracing, compression, static `ServeDir`)
- **Async**: `tokio`
- **Database**: `sqlx` (PostgreSQL, direct SQL — no heavy ORM fighting partitioned tables, materialized views, `fast_page` queries, or advisory locks)
- **Redis**: `redis` (`tokio-comp`, connection manager)
- **CKB ecosystem**: `ckb-types`, `ckb-jsonrpc-types`, `ckb-sdk`
- **HTTP / WS clients**: `reqwest`, `tokio-tungstenite`
- **Serialization & Numbers**: `serde`, `serde_json`, `csv`, `rust_decimal` / `bigdecimal`
- **Auth / Crypto / Mail**: `jsonwebtoken`, `secp256k1`, `bitcoin`, `lettre`
- **Observability**: `tracing`, `tracing-subscriber`, `sentry`

---

## 6. Phased Execution Plan (Phase 0–4)

### Phase 0: Contract Baseline & Parity Diff Harness
**Objectives**:
1. Inventory all routes from `../ckb-explorer/config/routes.rb` and `config/routes/v2.rb` (~85 endpoints) with method, headers, auth, and response type.
2. Build a deterministic PostgreSQL 14 test database:
   - Initialize schema via `psql < ../ckb-explorer/db/structure.sql`.
   - Run a one-time Ruby seeding script reusing `../ckb-explorer/test/test_helper.rb` (`prepare_node_data`) and `../ckb-explorer/test/factories/` to populate representative records across all modules, then snapshot with `pg_dump` into `tests/parity/seed.sql`.
   - Seed required Redis `StatisticInfo` keys (or document snapshot command).
3. Implement the parity diff runner (`tests/parity/`):
   - Sends identical HTTP requests to Rails and Rust against the same read-only PG/Redis snapshot.
   - Asserts exact HTTP status, key headers, strict JSON type & value equality, and CSV byte equality.
   - Supports configurable ignored volatile fields and 1-retry on live-traffic block-boundary drift.

**Exit Gate**: Parity runner passes Rails-vs-Rails self-diff (0 mismatches) with initial test cases derived from `../ckb-explorer/test/controllers/`.

### Phase 1: API Skeleton & Core Read-Only Endpoints
**Objectives**:
1. Build `crates/core` and `crates/api` foundations: config loading, PG/Redis pools, V1 header/JSON:API/error middleware, V2 error/pagination helpers, CORS, rate limiting, static `public/` serving, `GET /`, catch-all 404.
2. Implement high-traffic core read endpoints:
   - **V1**: `blocks`, `ckb_transactions` (`index`, `show`, `POST /query`), `block_transactions`, `addresses`, `address_transactions`, `address_pending_transactions`, `address_live_cells`, `address_deployed_cells`, `cell_input_{lock_scripts,type_scripts,data}`, `cell_output_{lock_scripts,type_scripts,data}`, `suggest_queries`, `statistics`, `statistic_info_charts`, `daily_statistics`, `epoch_statistics`, `distribution_data`, `monetary_data`, `market_data`, `nets`, `external/stats`.
   - **V2**: `ckb_transactions` (`details`, `display_inputs`, `display_outputs`, `rgb_digest`), `transactions` (`raw`, `details`), `pending_transactions`, `blocks` (`ckb_node_versions`, `by_epoch`), `statistics` (`transaction_fees`, `contract_resource_distributed`), `monitors/daily_statistics`.

**Exit Gate**: 0 parity diffs on `seed.sql` + 24h shadow traffic mirroring via Nginx with 0 real diffs and P99 latency <= Rails.

### Phase 2: Ecosystem Modules, Write Endpoints & CSV Exports
Implement and parity-verify module by module:
1. **DAO & Scripts/Contracts**: `dao_depositors`, `dao_contract_transactions`, `address_dao_transactions`, `dao_events`, `contracts`, `contract_transactions`, `v2/scripts/*`.
2. **UDT / xUDT / Omiga / Fungible Tokens**: `udts` (incl. `update`, `holder_allocation`), `xudts` (incl. `snapshot`), `omiga_inscriptions`, `fungible_tokens`, `udt_queries`, `udt_transactions`, `address_udt_transactions`, `udt_verifications` (SMTP), `udt_hourly_statistics`.
3. **NFT & CoTA**: `v2/nft/collections/*`, `items`, `transfers`, `cota/*` (CoTA Aggregator client).
4. **RGB++ & Bitcoin**: `v2/bitcoin_transactions`, `bitcoin_addresses`, `bitcoin_statistics`, `rgb_transactions`, `rgb_live_cells`, `rgb_assets_statistics`, `rgb_top_holders`.
5. **Fiber**: `v2/fiber/{peers,channels,graph_nodes,graph_channels,statistics}`.
6. **Portfolio & DAS**: `v2/portfolio/*` (JWT + signature verification), `v2/das_accounts`.
7. **All 9 `download_csv` endpoints**.

**Exit Gate**: 100% HTTP routes pass parity diff; Rails `web` process can be fully replaced by Rust.

### Phase 3: BlockSyncer & PoolSyncer
**Objectives**:
1. Rewrite `CkbSync::NewNodeDataProcessor` (block/tx/cell output ingestion, UDT/DAO/address accounting, reorg rollback) in `crates/syncer` using `ckb-types` / `ckb-jsonrpc-types` / `ckb-sdk`.
2. Rewrite `lib/websocket.rb` (`ImportPendingTxWorker` subscribing to CKB WS `new_transaction`).
3. Keep the PostgreSQL advisory lock `"CkbSyncer"` shared between `blocksyncer` and `poolsyncer` (also prevents accidental Ruby/Rust concurrent writes).
4. Enqueue existing Sidekiq-compatible job payloads into Redis if Rails `worker` is still running during transition.

**Exit Gate**: Sync identical block ranges (offline VCR blocks `0..34` plus a real testnet range containing DAO, UDT, NFT, RGB++, and a chain reorg) into two fresh databases using Ruby Syncer and Rust Syncer, and verify **row-by-row SQL diff parity** across all core tables.

### Phase 4: Background Workers & Scheduler
**Objectives**:
1. Replace Sidekiq (`app/workers/`, ~36 workers) and `rufus-scheduler` (`lib/scheduler.rb`, ~25 cron/interval triggers) in `crates/worker` using Tokio tasks + PostgreSQL/Redis job dispatch with overlap protection (`overlap: false` semantics).
2. Migrate workers by domain:
   - **Charts & Statistics**: `Charts::{DailyStatistic,BlockStatistic,EpochStatistic,ForkedEventProcessor}`, `AverageBlockTimeGenerator`, `StatisticInfo` periodic Redis resets (`transactions_count_per_minute`, `average_block_time`, `transaction_fee_rates`, `transactions_last_24hrs`, `hash_rate`, `blockchain_info`, `address_balance_ranking`, `miner_ranking`, `last_n_days_transaction_fee_rates`), `GenerateStatisticsDataWorker`, `GenerateUdtHourlyStatisticWorker`, `GenerateUdtHolderAllocationWorker`, `GenerateRgbppAssetsStatisticWorker`.
   - **DAO & Address Accounting**: `DaoContractUnclaimedCompensationGenerator`, `AddressAverageDepositTimeGenerator`, `AddressUnclaimedCompensationGenerator`, `CalculateAddressInfoWorker`, `UpdateAddressInfoWorker`, `CleanAddressBlockSnapshotWorker`.
   - **Token / Contract / Cleanup**: `UpdateH24CkbTransactionsCountOnUdtsWorker`, `UpdateH24CkbTransactionsCountOnCollectionsWorker`, `UpdateUdtInfoWorker`, `XudtTagWorker`, `TokenCollectionTagWorker`, `TokenTransferDetectWorker`, `ContractStatisticWorker`, `AnalyzeContractFromCellDependencyWorker`, `SsriContractWorker`, `CleanRejectedTxWorker`, `FlushInputsOutputsCacheWorker`, `UpdateBlockSizeWorker`, `UpdateTxBytesWorker`.
   - **Ecosystem Integrations**: `FetchCotaWorker`, `BitcoinTransactionDetectWorker`, `BitcoinVoutSpentCheckerWorker`, `BitcoinStatistic.refresh`, `FiberDetectWorker`, `FiberGraphDetectWorker`, `UpdateFiberChannelWorker`.
3. Retire Sidekiq (including `/sidekiq` web UI), `rufus-scheduler`, and the Ruby runtime completely.
4. *(Optional post-retirement cleanup)*: Once Ruby is fully decommissioned, evaluate schema/index optimizations and removing Rails-only artifacts (`ar_internal_metadata`, `table_record_counts`).

**Exit Gate**: Run each Rust worker and scheduled job against a cloned DB/Redis snapshot and verify resulting DB rows (`daily_statistics`, `block_statistics`, `epoch_statistics`, `udt_hourly_statistics`, `udt_holder_allocations`, `contracts`, `fiber_*`, `bitcoin_*`, etc.) and Redis `StatisticInfo` values match the legacy Ruby workers within expected precision; zero Sidekiq queues remaining.

---

## 7. Nginx Path-Based Shadow Mirroring & Cutover Playbook

Nginx's built-in `mirror` module discards mirrored response bodies. To compare live responses with zero impact on user latency:

```text
Client ─▶ Nginx (path filter + split_clients sampling)
            ├─ primary ──▶ Rails (serves client)
            └─ mirror ───▶ Diff Sidecar (async)
                              ├─▶ Rails
                              └─▶ Rust
                                    └─ compare status/headers/JSON (retry once on drift) ─▶ JSON logs (stdout)
```

### Example Nginx Config
```nginx
http {
    upstream rails_backend { server 127.0.0.1:3000; }
    upstream rust_backend  { server 127.0.0.1:3001; }
    upstream diff_sidecar  { server 127.0.0.1:4000; }

    split_clients "${request_id}" $mirror_enabled {
        5%      1;
        *       0;
    }

    server {
        listen 80;

        # Mirrored read-only routes
        location ~ ^/api/v1/(blocks|transactions|addresses|statistics|suggest_queries) {
            mirror /_mirror;
            mirror_request_body off;
            proxy_pass http://rails_backend;
            proxy_set_header Host $host;
        }

        # Explicitly whitelisted read-only POST routes
        location = /api/v1/transactions/query {
            mirror /_mirror;
            mirror_request_body on;
            proxy_pass http://rails_backend;
            proxy_set_header Host $host;
        }

        # Unmigrated & write routes (never mirrored)
        location / {
            proxy_pass http://rails_backend;
            proxy_set_header Host $host;
        }

        location = /_mirror {
            internal;
            if ($mirror_enabled = 0) { return 204; }
            if ($request_method !~ ^(GET|HEAD|POST)$) { return 204; }

            proxy_pass http://diff_sidecar$request_uri;
            proxy_pass_request_headers on;
            proxy_set_header Host $host;
            proxy_set_header X-Original-URI $request_uri;
            proxy_connect_timeout 500ms;
            proxy_read_timeout 5s;
        }
    }
}
```

### Rollout Steps
1. Ramp `split_clients` from `1%` -> `10%` -> `100%` on each batch of read routes.
2. Never mirror mutating endpoints (`PUT /api/v1/udts/:id`, `PUT /api/v1/udt_verifications/:id`, `POST /api/v2/portfolio/*`, `POST /api/v2/fiber/peers`).
3. Once a route batch holds 0 real diffs for 24h, flip `proxy_pass` to `http://rust_backend` and remove `mirror`. Rollback is a 1-line revert + `nginx -s reload`.
