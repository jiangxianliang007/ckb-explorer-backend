# ckb-explorer-rust

A Rust rewrite of [ckb-explorer](https://github.com/nervosnetwork/ckb-explorer) focused on **100% external API and PostgreSQL schema compatibility**.

## Roadmap (Phase 0–4)

- **Phase 0**: Automated Rails-vs-Rust parity diff harness & deterministic PostgreSQL test snapshot
- **Phase 1**: HTTP API core (`axum` + `sqlx` + `redis`) and high-traffic read-only V1/V2 endpoints
- **Phase 2**: Ecosystem modules (DAO, Scripts/Contracts, UDT/xUDT/Omiga, NFT/CoTA, RGB++/Bitcoin, Fiber, Portfolio, DAS), write endpoints, and CSV exports
- **Phase 3**: `blocksyncer` (CKB JSON-RPC + reorg) and `poolsyncer` (CKB WebSocket `new_transaction`)
- **Phase 4**: `worker` (background jobs + built-in cron scheduler, replacing Sidekiq & `rufus-scheduler` to retire the Ruby runtime)

## Planned Workspace Layout

```text
.
├── Cargo.toml
├── src/main.rs         # Single binary CLI: api | blocksyncer | poolsyncer | worker
├── crates/
│   ├── core/           # Config, PG/Redis pools, CKB/BTC helpers, SQL queries
│   ├── api/            # Axum V1/V2 routes, middlewares, serializers, JWT, CSV
│   ├── syncer/         # BlockSyncer & PoolSyncer
│   └── worker/         # Background workers & built-in cron scheduler
├── tests/parity/       # Parity diff runner, Nginx shadow diff sidecar, seed.sql
└── docs/               # Design docs and migration plans
```

## Documentation

- Rewrite plan & Nginx shadow mirroring playbook: [`docs/2026-12-11-rust-rewrite-plan.md`](docs/2026-12-11-rust-rewrite-plan.md)
- Agent & contributor guidelines: [`AGENTS.md`](AGENTS.md)
