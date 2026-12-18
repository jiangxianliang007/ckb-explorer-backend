# Canary Traffic Migration Guide (Partial Cutover with Continuous Diff)

This guide explains how to progressively shift **all `/api/` traffic** (reads and writes) from the legacy Rails API to `ckb-explorer-backend` (Rust) by percentage while keeping continuous shadow diffing (`diff-sidecar`) active in parallel.

For initial binary/container deployment and shadow-only setup, see [deployment.md](deployment.md). For documented intentional wire-format differences and retired legacy endpoints, see [rails-intentional-differences.md](rails-intentional-differences.md).

---

## 1. Architecture

Canary traffic splitting and shadow diffing operate independently in Nginx:

```text
                        ┌── primary (/api/*, X%)      ──▶ rust_backend  (serves client)
                        ├── primary (/api/*, 100-X%)  ──▶ rails_backend (serves client)
client ──▶ Nginx ───────┼── primary (/, /sidekiq)     ──▶ rails_backend (serves client)
                        │
                        └── mirror (sampled, 1%, async) ──▶ diff-sidecar
                                                              ├─▶ replays read requests to BOTH
                                                              │   rails_backend and rust_backend
                                                              └─▶ skips write requests (log only)
```

Because `diff-sidecar` replays every sampled mirrored read request independently to both `rails_backend` and `rust_backend` (and automatically skips DB-writing requests so they are never executed twice), you can ramp live `/api/` traffic to Rust (`5% → 10% → 25% → 50% → 100%`) while keeping `1%` shadow diffing running continuously without changing `diff-sidecar`.

---

## 2. Pre-Cutover Checklist

Before routing all `/api/` traffic (including writes) to Rust, verify the following items:

### 2.1 Deploy Latest `main` Image
Ensure the Rust API deployment is running commit `f88abf4` or newer from `nervosnetwork/ckb-explorer-backend` (`main`), which includes:
- Full read-only V1/V2 API parity (including `/api/v2/scripts/ckb_transactions`, Mainnet CKB2019 short ACP address `code_hash`, `/api/v2/transactions/:id/raw`, and `/api/v2/udt_hourly_statistics` caching)
- Full parity for the remaining **2 write endpoints**:
  - `PUT/PATCH /api/v1/udts/:id` (initial email + `published = true`, email format & `decimal` validation, xUDT read-only field guards, 10-minute verification token expiry, and 128 KB `icon_file` size guard)
  - `PUT/PATCH /api/v1/udt_verifications/:id` (PostgreSQL `sent_at` 1-minute rate limit, `last_ip` tracking, CSPRNG 6-digit token, STARTTLS SMTP delivery, and `en`/`zh_CN` email templates)
- Retirement of unused legacy endpoints (legacy Fiber Peers/Channels and Portfolio; see [rails-intentional-differences.md](rails-intentional-differences.md#8-removed-legacy--unused-endpoints))
- CORS parity with Rails (`PARTNER_DOMAINS` + Vercel preview regex)
- Graceful shutdown on `SIGTERM` / `SIGINT` for zero-downtime rolling updates

### 2.2 Infrastructure & Credentials
- **Replicas**: Run at least **2 replicas** of `ckb-explorer-rust-api` for availability during rolling updates.
- **Database Credentials (Read-Write Required)**: If Rust used a read-only PostgreSQL user during shadow testing, switch `DATABASE_URL` to a role with write permissions on `udts` and `udt_verifications`.
- **Database Pool & Guardrails**: Verify `DB_MAX_CONNECTIONS` (default `10` per pod) and `DB_STATEMENT_TIMEOUT_MS` (default `15000`) fit your RDS connection budget as traffic scales up.
- **Isolated Redis**: Point Rust `REDIS_URL` to a dedicated cache Redis instance (e.g., `ckb-explorer-rust-redis` with `maxmemory-policy allkeys-lru`), completely separate from the Rails Sidekiq Redis instance.
- **SMTP Credentials**: Pass the same `SMTP_ADDRESS`, `SMTP_PORT`, `SMTP_USER`, and `SMTP_PASSWORD` environment variables used by Rails (`SMTP_FROM` defaults to `noreply-ckb-explorer@nervos.org` and `SMTP_PORT=587` uses STARTTLS automatically).
- **CORS (`PARTNER_DOMAINS`)**: If Rails has `PARTNER_DOMAINS` configured in Kubernetes, pass the same env var to Rust pods.
- **Rolling Restarts (`SIGTERM`)**: Rust drains in-flight requests on `SIGTERM`/`SIGINT`. Pairing this with a short Kubernetes `preStop` sleep (e.g., `5s`) ensures endpoint removal finishes before the listener closes.

### 2.3 Cross-Backend Write Interoperability & Testnet Smoke Test
The two UDT write endpoints (`PUT /api/v1/udts/:id` and `PUT /api/v1/udt_verifications/:id`) store all state in the shared PostgreSQL tables (`udts` and `udt_verifications`). Even during partial cutover (e.g., 50% Rust / 50% Rails), a verification token requested through Rust can be validated by Rails and vice versa.

Before enabling write traffic on Mainnet, smoke-test both endpoints once on **Testnet** against Rust to verify DB write permissions and live SMTP delivery:
1. Trigger `PUT /api/v1/udt_verifications/<type_hash>` on a Testnet UDT and verify receipt of the 6-digit verification email (and that an immediate retry within 1 minute returns `400` / code `1036`).
2. Submit `PUT /api/v1/udts/<type_hash>` with the received token and verify the update persists cleanly in PostgreSQL.

---

## 3. Simplified Nginx Configuration (All `/api/` Traffic + 1% Diff)

With both write endpoints at full parity and all 3 read-only `POST` endpoints (`POST /api/v1/transactions/query`, `POST /api/v2/das_accounts`, `POST /api/v2/bitcoin_transactions`) already shadow-verified, Nginx needs **no method/path `map`** — a single `split_clients` block can split all `/api/` requests directly between `rust_backend` and `rails_backend`, while keeping `/` and `/sidekiq` on Rails.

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

    # 1. Unified canary percentage for all /api/ traffic (reads & writes).
    #    Ramp progressively: 5% -> 10% -> 25% -> 50% -> 100%
    #    Remove the rust_backend line (or set to 0%) for instant rollback.
    split_clients "${request_id}-canary" $target_backend {
        5%      rust_backend;
        *       rails_backend;
    }

    # 2. Continuous shadow diff sampling (independent hash salt).
    #    diff-sidecar automatically skips write endpoints (log-only, never replayed).
    split_clients "${request_id}-mirror" $mirror_enabled {
        1%      1;
        *       0;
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

        # Root static files and /sidekiq UI stay on Rails until Phase 4
        location / {
            proxy_pass http://rails_backend;
            proxy_http_version 1.1;
            proxy_set_header Connection "";
            proxy_set_header Host $host;
        }
    }
}
```

Validate and reload without dropping connections:

```bash
nginx -t && nginx -s reload
```

Verify split distribution from the edge:

```bash
# Run several times; ~5% should show X-Explorer-Backend: rust_backend
for i in $(seq 1 40); do
  curl -sI -H 'Content-Type: application/vnd.api+json' \
       -H 'Accept: application/vnd.api+json' \
       https://<api-host>/api/v1/statistics/tip_block_number \
    | grep -i '^x-explorer-backend:'
done | sort | uniq -c
```

---

## 4. Recommended Rollout Stages & Monitoring

| Stage | `/api/` Canary (`$target_backend`) | Shadow Diff (`$mirror_enabled`) | Minimum Soak Window |
|---|---:|---:|---|
| Stage 1 | `5%` | `1%` | 2–4 hours |
| Stage 2 | `10%` | `1%` | 12–24 hours |
| Stage 3 | `25%` | `1%` | 24 hours |
| Stage 4 | `50%` | `1%` | 24 hours |
| Stage 5 | `100%` | `1%` | 48+ hours (before disabling shadow mirror & retiring Rails `web`) |

### What to Monitor at Every Stage (OpenObserve / Kubernetes)
1. **Rust API HTTP Access Logs (`target: "http_access"`)**:
   - `5xx` rate must remain `0%` (investigate any `status >= 500`).
   - Latency (`latency_ms`) P95 / max stays well below Rails baseline.
2. **Rust Warnings & Errors (`level IN ('WARN', 'ERROR')`)**:
   - Watch for `sqlx::query` slow statements (`> 1s`), DB write/pool errors, SMTP delivery errors, or Redis errors.
3. **`diff-sidecar` Logs**:
   - `"event": "summary"` should keep `failed_rust = 0` and `timeouts_rust = 0`.
   - Any `"event": "diff"` entries outside [rails-intentional-differences.md](rails-intentional-differences.md) should be triaged before raising the canary percentage.
4. **Upstream Health**:
   - Nginx upstream `502`/`504` counts split by `$target_backend`.
   - PostgreSQL RDS CPU, active connections, and IOPS.
   - `ckb-explorer-rust-redis` memory usage and eviction rate.
   - Frontend browser console / Sentry for unexpected CORS errors or client-side parsing issues.

---

## 5. Instant Rollback

To immediately shift all live `/api/` traffic back to Rails (while optionally preserving the 1% shadow diff):

1. Update `split_clients "${request_id}-canary" $target_backend` so all traffic maps to `rails_backend`:
   ```nginx
   split_clients "${request_id}-canary" $target_backend {
       *       rails_backend;
   }
   ```
2. Reload Nginx:
   ```bash
   nginx -t && nginx -s reload
   ```

No database rollback is required because Rust and Rails share the exact same PostgreSQL schema and UDT verification state.

---

## 6. Post-100% Cutover Cleanup

Once `100%` of `/api/` traffic has soaked cleanly on Rust:

1. Disable `/_mirror` in Nginx and shut down `ckb-explorer-diff-sidecar`.
2. Route all traffic—including root static endpoints (`/`, `/robots.txt`, `/api_doc.html`, `/maintenance.json`, which are compiled directly into the Rust binary)—to `rust_backend`.
3. Decommission the legacy Rails `web` (`ckb-explorer-api` / Puma) Deployment.
   > **Note**: Keep the legacy Rails background deployments (`blocksyncer`, `poolsyncer`, `worker`, `scheduler`) running until Phase 3/4 is complete. If you still need the `/sidekiq` Web UI, keep a single minimal `ckb-explorer-api` pod and use **Option B** below.

### 6.1 Final Nginx Configuration (100% Rust, Rails Web Decommissioned)

**Option A — Full cutover (recommended when `/sidekiq` Web UI is not exposed via Nginx):**

```nginx
http {
    upstream rust_backend {
        server ckb-explorer-rust-api:3001;
        keepalive 64;
    }

    server {
        listen 80;

        # All /api/* and root static routes (/, /robots.txt, /api_doc.html, /maintenance.json)
        location / {
            proxy_pass http://rust_backend;
            proxy_http_version 1.1;
            proxy_set_header Connection "";
            proxy_set_header Host $host;
            proxy_set_header X-Real-IP $remote_addr;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_set_header X-Forwarded-Proto $scheme;
        }
    }
}
```

**Option B — 100% Rust for API & static routes, keeping `/sidekiq` on a minimal Rails pod:**

```nginx
http {
    upstream rust_backend {
        server ckb-explorer-rust-api:3001;
        keepalive 64;
    }

    upstream rails_backend {
        server ckb-explorer-api:3000;
        keepalive 8;
    }

    server {
        listen 80;

        location ^~ /sidekiq {
            proxy_pass http://rails_backend;
            proxy_http_version 1.1;
            proxy_set_header Connection "";
            proxy_set_header Host $host;
            proxy_set_header X-Real-IP $remote_addr;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_set_header X-Forwarded-Proto $scheme;
        }

        location / {
            proxy_pass http://rust_backend;
            proxy_http_version 1.1;
            proxy_set_header Connection "";
            proxy_set_header Host $host;
            proxy_set_header X-Real-IP $remote_addr;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
            proxy_set_header X-Forwarded-Proto $scheme;
        }
    }
}
```

### 6.2 Reload & Smoke-Test

```bash
nginx -t && nginx -s reload

# Verify root static routes and API are served by Rust
for path in "/" "/robots.txt" "/api_doc.html" "/maintenance.json"; do
  echo "=== $path ==="
  curl -sS -i "https://<api-host>${path}" | head -n 10
done

curl -sS -H 'Content-Type: application/vnd.api+json' \
     -H 'Accept: application/vnd.api+json' \
     "https://<api-host>/api/v1/statistics/tip_block_number"
```

After verifying traffic is 100% served by `ckb-explorer-rust-api` with `0` errors:
- Scale down and remove `ckb-explorer-diff-sidecar`.
- Scale down and remove `ckb-explorer-api` (Puma web) if using Option A (or scale to `1` minimal replica if using Option B for `/sidekiq`).
