# Hopper

> The engine half of **Huppelvuur** ("hopping fire"): it keeps one Spot VM alive by creating its replacement before the current one is preempted.

## Controller

| Endpoint | Caller | Purpose |
| :--- | :--- | :--- |
| `GET /healthz` | Cloud Run | Liveness. |
| `POST /v1/hop` | The dying VM (watcher, or `shutdown-script` backup) | Create a successor unless one is already running or booting. |
| `POST /v1/reconcile` | Cloud Scheduler (hourly) | Make sure one VM exists. |

Both hop endpoints run the same `Hopper::ensure`: if another VM of the workload is `PROVISIONING`, `STAGING` or `RUNNING` it answers `already_covered` and writes nothing; otherwise it inserts one VM from the template and confirms capacity through the zone operation. Results: `200` (`created`, `already_covered`, `paused`), `503` (`exhausted`, every zone failed), `500` (`fatal`).

Configuration is by environment variable: `PROJECT_ID`, `WORKLOAD`, `TEMPLATE`, `CANDIDATE_ZONES` (required), `PAUSED`, `INSERT_TIMEOUT_SECS`, `WAIT_TIMEOUT_SECS`, `PORT`. The Terraform module in `vuur` sets them.

```text
controller/
├── Cargo.toml, Cargo.lock, rustfmt.toml
├── Dockerfile        # rust:alpine (amd64, musl) -> distroless/static, ~6.6 MB
└── src/
    ├── main.rs       # axum server, config, graceful shutdown
    ├── config.rs     # env-driven config
    ├── gcp.rs        # ComputeClient trait, live REST client, token cache, error classification
    ├── hopper.rs     # idempotency + zone fallback state machine, mock-based tests
    └── routes.rs     # /healthz, /v1/hop, /v1/reconcile
```

## Develop

```bash
. "$HOME/.cargo/env"
cd controller
cargo test
cargo clippy --all-targets -- -D warnings && cargo fmt --check
podman build -t <image> .
```

The image is published by CI as `ghcr.io/huppelvuur/hopper:<version>`.
