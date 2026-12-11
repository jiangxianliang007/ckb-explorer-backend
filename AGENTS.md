## Project Context
- This repository is a Rust rewrite of `../ckb-explorer` (Ruby on Rails 7), covering **Phase 0–4** (Parity Harness, V1/V2 HTTP API, BlockSyncer & PoolSyncer, Background Workers & Scheduler).
- Full architecture, compatibility rules, and phased milestones live in `docs/2026-12-11-rust-rewrite-plan.md`. Read it before making structural decisions.
- `../ckb-explorer` is the **read-only reference implementation**. Inspect it whenever exact legacy behavior is unclear; never modify files in `../ckb-explorer`.

## Non-Negotiable Compatibility Rules
1. **Shared PostgreSQL Schema**: Reuse `../ckb-explorer/db/structure.sql` 1:1. Do not introduce incompatible schema changes while legacy Rails components still share the database.
2. **Exact Wire Compatibility**:
   - **V1**: Enforce `Content-Type: application/vnd.api+json` and `Accept: application/vnd.api+json`. Emit JSON:API envelopes (`data`, `meta`, `links`) and serialize numeric attributes as **strings** wherever Rails serializers do `.to_s`.
   - **V2**: Do **not** enforce V1 media-type headers. Match exact plain JSON / Jbuilder shapes and pagination metadata.
   - **Errors**: Match `RequestErrorSerializer` payloads, HTTP status codes, empty-body `404`s (e.g., invalid `sort`), and catch-all `404` `{"message":"Not Found"}`.
   - **Headers & Auth**: Preserve `Cache-Control`, `ETag`, CSV `Content-Type`/`Content-Disposition`, and Portfolio JWT compatibility (`SECRET_KEY_BASE`).
3. **Database Semantics**:
   - Respect partitioned tables (`cell_outputs_*`, `ckb_transactions_*`), `bytea` hashes (`0x`-prefixed hex in APIs), and `paranoia` soft deletes (`deleted_at IS NULL`).
   - Syncers must acquire the PostgreSQL advisory lock `"CkbSyncer"` to remain mutually exclusive with legacy Ruby syncers.
4. **No Memcached**: Do not add Memcached clients; use Redis only where the legacy app uses Redis.

## Engineering Conventions
- Prefer direct SQL via `sqlx` over heavy ORMs.
- Use official Nervos Rust crates (`ckb-types`, `ckb-jsonrpc-types`, `ckb-sdk`) instead of reimplementing CKB primitives.
- Keep the workspace lean (`crates/core`, `crates/api`, `crates/syncer`, `crates/worker`, `tests/parity`). Avoid speculative abstractions.
- Every migrated endpoint, syncer, or worker must be verified against `../ckb-explorer` (parity HTTP diff for APIs; DB/Redis state diff for syncers and workers) before considering it complete.
- Never mirror or replay mutating endpoints (`PUT`/`DELETE` or write `POST`s) against production databases.
