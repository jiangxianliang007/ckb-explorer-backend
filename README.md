# ckb-explorer-rust

A Rust rewrite of [ckb-explorer](https://github.com/nervosnetwork/ckb-explorer) with
**100% external API and PostgreSQL schema compatibility** (Phase 0–2 complete, Phase 3/4 pending).

## Layout

```text
Cargo.toml                     # workspace (root binary: ckb-explorer-rust)
src/main.rs                    # CLI: `api` subcommand
crates/core/                   # Config, PG row mapping, Redis/memory cache, external-service traits/clients
crates/api/                    # Axum V1/V2 API (see docs/route-inventory.md)
tests/parity/                  # Parity diff runner, Nginx shadow sidecar, seed.sql, cases.txt
scripts/setup-test-db.sh       # throwaway PG cluster + structure.sql + seed.sql
docs/
  2026-12-11-rust-rewrite-plan.md
  route-inventory.md
```

## Run

```bash
cp .env.example .env   # optional; defaults work for local dev
DATABASE_URL=postgres://postgres@127.0.0.1:55432/ckb_explorer_test?host=/tmp cargo run --bin ckb-explorer-rust -- api
# listens on $PORT (default 3000)
```

Redis is optional: when `REDIS_URL` is unset/unreachable the API falls back to an in-memory cache.

### Shadow / log-only deployment modes

For production shadow traffic analysis (responses discarded by Nginx `mirror`):

- `SHADOW_LOG_WRITES=1` — DB-writing endpoints (`POST /portfolio/sessions|addresses`,
  `PUT/PATCH /portfolio/user`, `POST /fiber/peers`, `PUT/PATCH /udts/*` and
  `/udt_verifications/*`) only log one `shadow_write` line (method + path, no body)
  and return `204` without executing. Route mirrored write traffic **directly to Rust**
  (internal mirror location), never through `diff-sidecar` (which would replay the
  write to Rails a second time).
- `LOG_ONLY_EXTERNAL_RPC=1` — outbound DAS/COTA/Bitcoin/Fiber/CKB RPCs are not sent;
  each would-be call is logged (`rpc_log_only` target) and empty defaults returned.
  This lets a deployment run without reachable external RPC endpoints while still
  recording which integrations real traffic actually exercises.

## Test

```bash
cargo test --workspace

# PG-backed contract tests (needs scripts/setup-test-db.sh first):
scripts/setup-test-db.sh
TEST_DATABASE_URL='postgres://postgres@127.0.0.1:55432/ckb_explorer_test?host=/tmp' \
  cargo test -p ckb-explorer-api --test pg_contract -- --ignored
```

## Live parity diff vs Rails (optional, needs a running Rails)

```bash
cargo run -p parity --bin parity-diff -- --rails http://127.0.0.1:3000 --rust http://127.0.0.1:3001 --cases tests/parity/cases.txt
cargo run -p parity --bin diff-sidecar -- --rails http://127.0.0.1:3000 --rust http://127.0.0.1:3001 --port 4000
```

See `docs/2026-12-11-rust-rewrite-plan.md` for the Nginx `mirror` configuration.
