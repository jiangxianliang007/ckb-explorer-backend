# Session Handoff Summary

> Purpose: everything the next agent needs to continue this rewrite without
> re-deriving it from chat history. Last updated after commit `8711db5`
> (remote `master`, synced 2026-12-15).

## 1. Goal and scope

Rewrite `../ckb-explorer` (Ruby 3.1.2 / Rails 7.0.8.7, read-only reference —
never modify it) in Rust with **100% external API compatibility** and 1:1
PostgreSQL schema reuse. Full plan: `docs/2026-12-11-rust-rewrite-plan.md`.

| Phase | Scope | Status |
|---|---|---|
| 0 | Parity harness, route inventory, deterministic test DB | **Done** |
| 1 | API skeleton + core read-only V1/V2 endpoints | **Done** |
| 2 | Ecosystem modules, write endpoints, auth, CSV exports | **Done** |
| 3 | `blocksyncer` (RPC + reorg) & `poolsyncer` (WS) | Not started |
| 4 | Sidekiq workers (~36) + `rufus-scheduler` (~25 triggers), retire Ruby | Not started |

Suggested next work: Phase 3, or production shadow deployment (Section 6).

## 2. Repository layout (current `master`)

```text
Cargo.toml                          # workspace; root binary `ckb-explorer-rust` (`api` subcommand)
src/main.rs
crates/core/                        # Config + legacy settings YAML parsing, PG row mapping, cache, external clients
crates/api/                         # Axum V1/V2 API (src/v1.rs, v2.rs, shaping.rs, dbq.rs, http.rs, state.rs, lib.rs)
tests/parity/                       # parity-diff CLI, diff-sidecar binary, seed.sql, cases.txt
scripts/setup-test-db.sh            # throwaway PG cluster + structure.sql + seed.sql (tests only!)
config/settings.{mainnet,testnet}.yml  # bundled legacy settings (in Docker image too)
Dockerfile, .github/workflows/docker.yml   # added after handoff point (Rust pinned, Debian trixie)
docs/
  2026-12-11-rust-rewrite-plan.md   # Phase 0-4 plan + Nginx mirror playbook
  route-inventory.md                # every active route -> handler mapping
  deployment.md                     # English deployment guide (systemd/Nginx/shadow)
  session-handoff.md                # this file
```

Git history highlights: `605d657` init · `736049b` Phase 0-2 implementation ·
several audit-fix commits (`0dcbac9`, `fb5e383`, `36465c8`, `2cd3681`) ·
`6cfe5c5` Fiber/DAS/BTC/CoTA semantics · `9498dac` sidecar write-skip ·
`7ec48c6` deployment doc · remote-only container/K8s work merged via PRs
(`6dfc0e5`, `a3017d2`, `d485a59`, `8711db5`). Coordinate before pushing
directly to `master` — recent remote commits came in via PRs.

## 3. Compatibility rules that must not regress

All encoded in `AGENTS.md`; the load-bearing ones:

- **V1**: `Content-Type`/`Accept` must be exactly `application/vnd.api+json`
  (415/406 `RequestErrorSerializer` bodies otherwise), JSON:API envelopes,
  numeric attributes serialized as **strings** wherever Rails used `.to_s`.
  Exceptions skipping the header check: `market_data`, `external/stats`.
- **V2**: no media-type enforcement; exact plain-JSON/Jbuilder shapes,
  Pagy-style `{data, meta:{total,page_size}}` pagination.
- **Errors**: legacy codes (V1 1001-1037, V2 2000-2013), empty-body 404s for
  invalid `sort`, catch-all `404 {"message":"Not Found"}`.
- **Caching/headers**: preserve per-endpoint `Cache-Control`/`ETag`;
  `Rack::Cache`+Memcached is **not** reproduced (only headers) — by design.
- **Auth**: Portfolio JWT is HS256 with the same `SECRET_KEY_BASE`;
  production signature verification is real secp256k1 recovery +
  blake160 + bech32 address-args comparison (`CkbSignatureVerifier`).
- **DB**: partitioned tables, `bytea` hashes as `0x` hex (except text-bytea
  columns `address_hash`/`issuer_address`/`txid`, decoded as UTF-8),
  soft-delete filtering (`deleted_at IS NULL` on `fiber_graph_*`),
  enum columns are integers in DB but string names on the wire.
- **No Memcached.** Direct SQL via `sqlx`, no ORM.

## 4. Notable legacy-semantics details (learned the hard way)

- `POST /api/v2/fiber/peers`: Ruby probes the **submitted**
  `rpc_listening_addr` with `list_channels({peer_id:null})`, merges addresses,
  returns `204`. Failure -> `2010/404`. (An earlier Rust version wrongly called
  `connect_peer` on the configured node and discarded the result; fixed.)
- DAS reverse lookup is `POST {DAS_INDEXER_URL}/reverse/record` with
  `key = 0x + last 20 bytes of script args`, only when args start with `0x05`;
  non-matching/failed lookups yield `""` (still cached). Results are strings.
- BTC tx query: legacy params are `[txid, 2]`; **all** transport failures ->
  `{} + 404`; partial successes -> `200` map.
- CoTA issuer endpoints call the aggregator: `show` returns
  `get_issuer_info` verbatim; `minted` uses legacy `is_claimed`
  `{lock_script,page,page_size}` reshaped to `{data, pagination}`. Lock hash
  from bech32 address is computed by mol-encoding the script
  (`core::external::address_to_lock_hash`).
- `contract_resource_distributed` uses `Contract.active` scope
  (`addresses_count!=0 AND total_referring_cells_capacity!=0 AND ckb_transactions_count!=0`),
  `code_hash_hash_type` fallback, and exact-decimal `ckb_amount` (no f64).
- RGB/BTC flags are **tag-driven** (`bitcoin_annotations.tags` contains
  `rgbpp` / `btc_time`); `rgb_txid` via first `bitcoin_transfers.lock_type`.
  Applied in tx detail, suggest, scripts, and V1 tx lists.
- SSRI RPC is **worker-only** in Rails; the API path only reads
  `ssri_contract_outpoint` from DB. The Rust `SsriClient` exists for Phase 4.
- `nets/*` reads CKB `local_node_info` RPC (cached 4h), fields selected by id.
- `monetary_data` series are pure formulas ported from `MonetaryData`
  (nominal APC/inflation/real, 8dp truncation) — see `crates/api/src/v1.rs`.
- CSV exports use legacy exporter headers/rows verbatim (blocks, address txs,
  dao depositors, UDT/xUDT/omiga, contract txs, NFT transfers, portfolio txs).

## 5. DB-writing endpoints (complete list)

| Endpoint | Effect |
|---|---|
| `POST /api/v2/portfolio/sessions` | INSERT `users` if new (find-or-create by address) |
| `PUT/PATCH /api/v2/portfolio/user` | UPDATE `users.name` |
| `POST /api/v2/portfolio/addresses` | INSERT `portfolios` rows |
| `POST /api/v2/fiber/peers` | INSERT/UPDATE `fiber_peers` (after probe) |
| `PUT/PATCH /api/v1/udts/{type_hash}` | UPDATE `udts` fields (token-checked if email set) |
| `PUT/PATCH /api/v1/udt_verifications/{type_hash}` | Upsert 6-digit token in `udt_verifications` + send mail |

Read-only POSTs (no DB writes): `/transactions/query`, `/das_accounts`,
`/bitcoin_transactions`. No DELETE routes exist.

## 6. Deployment & shadow comparison

Full guide: `docs/deployment.md`. Essentials:

- Build: `cargo build --release` (binary `ckb-explorer-rust api`, binds
  `0.0.0.0:$PORT`), or the Docker image from `master`.
- **Never** run `seed.sql`/`setup-test-db.sh` in production; no migrations.
- Env (see deployment doc for the full table): `DATABASE_URL` (same PG;
  read-only user for shadow), optional `REDIS_URL` (unset -> in-memory cache),
  `SECRET_KEY_BASE`/`AUTH_ACCESS_EXPIRE` identical to Rails,
  `CKB_NET_MODE`, `CKB_NODE_URL`, `DAS_INDEXER_URL`,
  `COTA_AGGREGATOR_URL`, `BITCOIN_NODE_URL`, `FIBER_NODE_URL`, `SSRI_URL`,
  optional `SMTP_*`. Settings YAML is bundled under `config/` in the repo/image.
- Nginx `mirror` + `split_clients` sampling: user traffic always served by
  Rails. **All** `/api/` traffic may be mirrored — the sidecar itself
  classifies writes:
  - reads: replayed to Rails+Rust, mismatches logged;
  - writes: **never replayed**, only a `{"write_only":true,...}` JSON line is
    emitted. (Per-user request: this replaced an earlier Rust-side
    `SHADOW_LOG_WRITES` / `LOG_ONLY_EXTERNAL_RPC` design, which was reverted —
    do not reintroduce log-only external RPCs; read endpoints must really
    call DAS/CoTA/BTC/Fiber/CKB.)
- Sidecar output: since the K8s/container update, JSON lines go to **stdout**
  (container logs), not a `diff.jsonl` file. Add `--bind` if you need it
  reachable off-loopback. Analyse with e.g.
  `jq -r 'select(.write_only) | "\(.method) \(.path)"' | sort | uniq -c`.
- There is **no** `diff.jsonl` analyser tool in the repo (only the live
  `parity-diff` CLI over `cases.txt`); adding a small report subcommand was
  suggested but not done.

## 7. Verification (how to re-check everything)

```bash
cargo test --workspace                       # unit + no-DB contract + wiremock external tests
cargo clippy --workspace --all-targets       # must be clean
scripts/setup-test-db.sh                     # throwaway PG (port 55432) + structure + seed
TEST_DATABASE_URL='postgres://postgres@127.0.0.1:55432/ckb_explorer_test?host=/tmp' \
  cargo test -p ckb-explorer-api --test pg_contract --test pg_all_routes -- --ignored
```

`pg_all_routes` drives 130+ routes against seeded PG with wiremock externals
and asserts statuses (200s must be non-empty), headers, and key body values.
`external_mock` covers DAS/BTC/CoTA/Fiber/SSRI/CKB via mock HTTP servers, the
real Portfolio verifier (valid + tampered), and SMTP capture.
Last known state: all suites pass, clippy clean,
`git -C ../ckb-explorer status --short` clean. **Re-run them first** — the
remote container commits landed after the last full run in the originating
session.

## 8. Remaining work / known gaps

1. **Phase 3 syncers**: `blocksyncer` (RPC polling since `CkbSync::NewNodeDataProcessor`,
   keep PG advisory lock `"CkbSyncer"`, handle reorgs) and `poolsyncer`
   (WS `new_transaction`). Acceptance: sync the same block range with Ruby and
   Rust syncers into two fresh DBs and diff rows (VCR blocks `0..34` +
   a real range with DAO/UDT/NFT/RGB++ and a reorg).
2. **Phase 4 workers/scheduler**: ~36 Sidekiq workers + ~25 rufus triggers
   (charts, DAO compensation, holder allocations, Fiber graph detect,
   BTC/RGB detection, SSRI contracts...). Also: `FiberDetectWorker` enqueue
   after peer creation belongs here (queue `fiber`). Accept via DB/Redis
   state diffs per worker.
3. **Live parity vs real Rails has never been run** (no Rails/Redis/Docker in
   the original dev environment). Before cutover, run the shadow deployment
   for >=24h per route batch and require zero real diffs.
4. Known intentional divergences / leftovers:
   - CoTA `GET /nft/cota/nft_classes` — Ruby action is empty with no template;
     Rust falls back to aggregator-info/DB list instead of a 500.
   - BTC signet/mainnet consolidation (`BITCOIN_SIGNET_*`) not implemented.
   - Mailer is a no-op when `SMTP_ADDRESS` is unset (dev fallback).
   - Sidecar `parity-diff` retry exists only in the CLI, not the sidecar;
     block-boundary drift false positives need manual triage.

## 9. Operational note: OpenObserve slow-query findings

Local Pi MCP for OpenObserve is configured in the **user-level**
`~/.pi/agent/mcp.json` (server name `openobserve`, do not copy its token into
any repo). Log streams: `k8s_pods`, `ckb_logs`, `fiber_logs`, `ckb_discovery`,
`ckb_block_auditor`, `triggers` (internal), `rds_slow_query`.

`rds_slow_query` analysis (5176 docs; classified from the latest 1000, slow
threshold ~1s, median ~1.66s): dominant types are `COUNT(*)` on
`account_books WHERE address_id=?` (450/1000), `cell_outputs` status/script
joins (`COUNT`/`SUM`/`COUNT DISTINCT`), `cell_dependencies COUNT DISTINCT ...
contract_cell_id IN (...)`, plus hourly `REFRESH MATERIALIZED VIEW
average_block_time_by_hour` (~75s avg). One `ckb_transactions` select group
showed extreme durations (avg ~1800s) needing full-SQL follow-up. These are
candidates for index/partition and count-caching work, independent of the
rewrite itself.

## 10. Pointers

- Plan & phased gates: `docs/2026-12-11-rust-rewrite-plan.md`
- Deployment: `docs/deployment.md`
- Route-by-route mapping: `docs/route-inventory.md`
- Rules for agents: `AGENTS.md`
- Legacy reference (read-only): `../ckb-explorer` (`config/routes.rb`,
  `config/routes/v2.rb`, `app/serializers/`, `app/lib/api/{v1,v2}/exceptions.rb`)
