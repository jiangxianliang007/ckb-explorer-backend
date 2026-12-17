# Canary Traffic Migration Guide (Partial Cutover with Continuous Diff)

This guide explains how to progressively shift live read traffic from the legacy Rails API to `ckb-explorer-rust` while keeping continuous shadow diffing (`diff-sidecar`) active in parallel.

For initial binary/container deployment and shadow-only setup, see [deployment.md](deployment.md). For documented intentional wire-format differences between Rust and legacy Rails, see [rails-intentional-differences.md](rails-intentional-differences.md).

---

## 1. Architecture

Canary traffic splitting and shadow diffing operate independently in Nginx:

```text
                        ┌── primary (reads, X%)  ──▶ rust_backend  (serves client)
                        ├── primary (reads, 100-X%) ─▶ rails_backend (serves client)
client ──▶ Nginx ───────┼── primary (writes, 100%) ──▶ rails_backend (serves client)
                        │
                        └── mirror (sampled, 1%, async) ──▶ diff-sidecar
                                                              ├─▶ replays read requests to BOTH
                                                              │   rails_backend and rust_backend
                                                              └─▶ skips write requests (log only)
```

Because `diff-sidecar` replays every sampled mirrored request independently to both `rails_backend` and `rust_backend`, you can ramp live read traffic to Rust (`5% → 10% → 25% → 50% → 100%`) while keeping `1%` shadow diffing running continuously without changing `diff-sidecar`.

---

## 2. Pre-Cutover Checklist

Before routing live client traffic to Rust, verify the following items:

### 2.1 Deploy Latest `master` Image
Ensure the Rust API deployment is running the latest `master` build (commit `f70ec29` or newer), which includes:
- `/api/v2/scripts/ckb_transactions` parity fixes
- Mainnet CKB2019 short ACP address `code_hash` fix
- `/api/v2/transactions/:id/raw` PG assembly + 10m Redis cache
- `/api/v2/udt_hourly_statistics` 5m Redis cache
- `PUT /api/v1/udts/:id` 128 KB `icon_file` size guard
- Clean UTC / integer / `null` formatting (see [rails-intentional-differences.md](rails-intentional-differences.md))

### 2.2 Infrastructure & Capacity
- **Replicas**: Run at least **2 replicas** of `ckb-explorer-rust-api` for availability during rolling updates.
- **Isolated Redis**: Point Rust `REDIS_URL` to a dedicated cache Redis instance (e.g., `ckb-explorer-rust-redis` with `maxmemory-policy allkeys-lru`), completely separate from the Rails Sidekiq Redis instance.
- **Database Pool & Guardrails**: Verify `DB_MAX_CONNECTIONS` (default `10` per pod) and `DB_STATEMENT_TIMEOUT_MS` (default `15000`) fit your RDS connection budget as traffic scales up.
- **Read-Only DB Credentials (Optional)**: During read-only canary stages, Rust only serves read traffic and can continue using a read-only PostgreSQL role if desired.

### 2.3 Known Rust-Side Gaps to Keep in Mind
Before routing **100%** of traffic or enabling **write** endpoints on Rust, note two operational items in `crates/api/src/lib.rs`:
1. **CORS Origins**: Rust currently allows `https://explorer.nervos.org`, `https://pudge.explorer.nervos.org`, and `http://localhost:3000`. Legacy Rails (`config/initializers/cors.rb`) additionally allows `https://ckb-explorer-*.magickbase.vercel.app` and `ENV["PARTNER_DOMAINS"]`. If production depends on `PARTNER_DOMAINS` or Vercel preview origins, align Rust's `CorsLayer` before shifting browser traffic for those origins.
2. **Graceful Shutdown (`SIGTERM`)**: `axum::serve` currently does not install a `SIGTERM` shutdown hook, so in-flight requests may receive `connection refused` at the exact instant a pod terminates during rolling restarts. Add `.with_graceful_shutdown(...)` before high-percentage cutover or perform pod restarts with a Kubernetes `preStop` sleep.

---

## 3. Traffic Scope: Read-Only Canary First, Keep Writes on Rails

`diff-sidecar` intentionally skips all DB-writing endpoints (`write_skipped`) so mirroring cannot trigger duplicate writes or verification emails. Consequently, the **6 write endpoints** have not been validated under live shadow traffic and still have parity gaps in Rust:

| Endpoint | Purpose | Why It Must Stay on Rails for Now |
|---|---|---|
| `PUT/PATCH /api/v1/udts/:id` | Submit or update UDT metadata (`symbol`, `description`, `icon_file`, `email`, etc.) | Rust does not yet persist `email`/`published` on initial submit, enforce xUDT read-only fields, validate email format, or check 10-minute verification token expiry. |
| `PUT/PATCH /api/v1/udt_verifications/:id` | Send 6-digit email verification code for UDT updates | Rust does not yet persist `sent_at`/`last_ip`, enforce 1-minute rate limiting, or support localized email templates; requires SMTP credentials on Rust pods. |
| `POST /api/v2/portfolio/sessions` | Wallet signature sign-in and JWT issuance | Rust does not yet forward `pub_key` or check address network mode; requires identical `SECRET_KEY_BASE` with Rails to share JWTs. |
| `PUT/PATCH /api/v2/portfolio/user` | Update Portfolio user display name | Requires identical `SECRET_KEY_BASE` with Rails; keep grouped with Portfolio writes. |
| `POST /api/v2/portfolio/addresses` | Bind watched addresses to a Portfolio user | Rust skips unknown addresses instead of `find_or_create_by_address_hash` like Rails. |
| `POST /api/v2/fiber/peers` | Register a Fiber peer after probing its RPC | Rust writes `fiber_peers` but does not enqueue Sidekiq's `FiberDetectWorker`. |

**Routing policy for Phase 1 Canary:**
- **Canary to Rust (`X%`)**: Read-only `GET` and `HEAD` requests under `/api/` (excluding `/api/v2/portfolio/` unless `SECRET_KEY_BASE` is confirmed identical between Rails and Rust).
- **Optional Read-Only `POST` Canary**: The three read-only query `POST` endpoints (`POST /api/v1/transactions/query`, `POST /api/v2/das_accounts`, `POST /api/v2/bitcoin_transactions`) have already been shadow-tested by `diff-sidecar` and can be safely included in the canary split once `GET`/`HEAD` is stable.
- **Always Route to Rails (`100%`)**: All `PUT`, `PATCH`, `DELETE` requests, all mutating `POST` endpoints, `/api/v2/portfolio/*` (until `SECRET_KEY_BASE` parity is verified), and `/sidekiq`.

---

## 4. Nginx Configuration (Canary Split + Continuous 1% Diff)

Update your existing Nginx configuration (extending the shadow setup from [deployment.md](deployment.md)) with two **independently salted** `split_clients` blocks and a `map` that restricts canary routing to safe read-only endpoints.

> **Important**: Use distinct hash keys (`"${request_id}-canary"` vs `"${request_id}-mirror"`) so the `1%` diff sample is statistically independent of the canary traffic bucket.

```nginx
http {
    upstream rails_backend {
        server ckb-explorer-api:3000;
        keepalive 32;
    }

    upstream rust_backend {
        server ckb-explorer-rust-api:3001;
        keepalive 32;
    }

    upstream diff_sidecar {
        server ckb-explorer-diff-sidecar:4000;
        keepalive 16;
    }

    # 1. Canary traffic percentage for safe read-only requests.
    #    Ramp progressively: 5% -> 10% -> 25% -> 50% -> 100%
    #    Set to 0% (or comment out the rust line) for instant rollback.
    split_clients "${request_id}-canary" $canary_bucket {
        5%      rust;
        *       rails;
    }

    # 2. Continuous shadow diff sampling (independent hash salt).
    split_clients "${request_id}-mirror" $mirror_enabled {
        1%      1;
        *       0;
    }

    # 3. Route only verified read-only requests to Rust when selected by canary.
    #    Keep all writes (PUT/PATCH/DELETE/mutating POST) and Portfolio on Rails.
    map "$request_method:$uri:$canary_bucket" $target_backend {
        # Keep Portfolio on Rails until SECRET_KEY_BASE & write parity are enabled
        ~^[^:]+:/api/v2/portfolio(/|$)                     rails_backend;

        # Canary GET/HEAD API traffic to Rust
        ~^(GET|HEAD):/api/.*:rust$                         rust_backend;

        # Optional: uncomment to include shadow-verified read-only POST endpoints
        # ~^POST:/api/v1/transactions/query/?:rust$        rust_backend;
        # ~^POST:/api/v2/das_accounts/?:rust$              rust_backend;
        # ~^POST:/api/v2/bitcoin_transactions/?:rust$      rust_backend;

        default                                            rails_backend;
    }

    server {
        listen 80;

        location /api/ {
            mirror /_mirror;
            mirror_request_body on;

            # Using a variable with upstream names forwards the original $request_uri
            proxy_pass http://$target_backend;
            proxy_http_version 1.1;
            proxy_set_header Connection "";
            proxy_set_header Host $host;
            proxy_set_header X-Real-IP $remote_addr;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_set_header X-Forwarded-Proto $scheme;

            # Expose which backend served the response for debugging/telemetry
            add_header X-Explorer-Backend $target_backend always;
        }

        location = /_mirror {
            internal;
            if ($mirror_enabled = 0) { return 204; }

            proxy_pass http://diff_sidecar$request_uri;
            proxy_pass_request_headers on;
            proxy_set_header Host $host;
            proxy_connect_timeout 500ms;
            proxy_read_timeout 5s;
        }

        location / {
            proxy_pass http://rails_backend;
            proxy_http_version 1.1;
            proxy_set_header Connection "";
            proxy_set_header Host $host;
        }
    }
}
```

Validate and apply without dropping connections:

```bash
nginx -t && nginx -s reload
```

Verify routing headers from the edge:

```bash
# Run several times; ~5% should show X-Explorer-Backend: rust_backend
for i in $(seq 1 40); do
  curl -sI -H 'Content-Type: application/vnd.api+json' \
       -H 'Accept: application/vnd.api+json' \
       https://<api-host>/api/v1/statistics/tip_block_number \
    | grep -i '^x-explorer-backend:'
done | sort | uniq -c

# Write endpoints must always show rails_backend
curl -sI -X PUT -H 'Content-Type: application/vnd.api+json' \
     -H 'Accept: application/vnd.api+json' \
     https://<api-host>/api/v1/udt_verifications/0x00 \
  | grep -i '^x-explorer-backend:'
```

---

## 5. Recommended Rollout Stages & Monitoring

| Stage | Read Canary (`$canary_bucket`) | Shadow Diff (`$mirror_enabled`) | Minimum Soak Window |
|---|---:|---:|---|
| Stage 1 | `5%` | `1%` | 2–4 hours |
| Stage 2 | `10%` | `1%` | 12–24 hours |
| Stage 3 | `25%` | `1%` | 24 hours |
| Stage 4 | `50%` | `1%` | 24 hours |
| Stage 5 | `100%` (reads) | `1%` | 48+ hours (before disabling shadow mirror) |

### What to Monitor at Every Stage (OpenObserve / Kubernetes)
1. **Rust API HTTP Access Logs (`target: "http_access"`)**:
   - `5xx` rate must remain `0%` (investigate any `status >= 500`).
   - Latency (`latency_ms`) P95 / max stays well below Rails baseline.
2. **Rust Warnings & Errors (`level IN ('WARN', 'ERROR')`)**:
   - Watch for `sqlx::query` slow statements (`> 1s`), DB pool timeouts, or Redis errors.
3. **`diff-sidecar` Logs**:
   - `"event": "summary"` should keep `failed_rust = 0` and `timeouts_rust = 0`.
   - Any `"event": "diff"` entries outside [rails-intentional-differences.md](rails-intentional-differences.md) should be triaged before raising the canary percentage.
4. **Upstream Health**:
   - Nginx upstream `502`/`504` counts split by `$target_backend`.
   - PostgreSQL RDS CPU, active connections, and read IOPS.
   - `ckb-explorer-rust-redis` memory usage and eviction rate.
   - Frontend browser console / Sentry for unexpected CORS errors or client-side parsing issues.

---

## 6. Instant Rollback

To immediately shift all live traffic back to Rails (while optionally preserving the 1% shadow diff):

1. Change `split_clients "${request_id}-canary" $canary_bucket` so all traffic maps to `rails`:
   ```nginx
   split_clients "${request_id}-canary" $canary_bucket {
       *       rails;
   }
   ```
2. Reload Nginx:
   ```bash
   nginx -t && nginx -s reload
   ```

No database rollback is required because Phase 1 canary routes only read-only endpoints to Rust.

---

## 7. Next Phase: Migrating Write Endpoints

Once read traffic is stably running at `100%` on Rust, complete the following before routing writes to Rust:
1. Close the remaining parity gaps on `PUT /api/v1/udts/:id` and `PUT /api/v1/udt_verifications/:id`, and configure SMTP credentials on Rust pods.
2. Share `SECRET_KEY_BASE` between Rails and Rust, complete `pub_key` and `find_or_create_by_address_hash` parity on Portfolio endpoints, and verify end-to-end on Testnet.
3. Implement `FiberDetectWorker` scheduling (Phase 4) or Sidekiq enqueue compatibility for `POST /api/v2/fiber/peers`.
4. Test all 6 write endpoints directly against Rust on Testnet before removing the write-to-Rails rules in Nginx.
