# Hopper

> The engine half of **Huppelvuur** *(Dutch: **huppelen** — to hop + **vuur** — fire)*: a small Rust service on Cloud Run that keeps one GCP Spot VM alive by creating its replacement before the current one is preempted.

**Huppelvuur** is a near-zero-overhead GCP Spot VM hopping system. When Google Cloud issues a preemption notice (up to **120 seconds** before ACPI shutdown via `preemption_notice_duration`, plus the 30-second shutdown period), the dying VM calls this controller. The controller starts an identical replacement from a Global Instance Template, trying the dying VM's zone first and then the other zones in an ordered list.

## Repositories

| Repo | Role |
| :--- | :--- |
| `workspace` | Project-level docs: architecture and plan (`docs/plan.md`), the v0.1 spike write-up, prior-art research, and `GOAL.md` (current state). |
| **`hopper`** (this repo) | The Rust Cloud Run controller (`controller/`) and its Dockerfile. |
| `vuur` | The Terraform module that deploys this controller, the in-VM scripts, examples, and the runbook (`docs/runbook.md`). |

`vuur` deploys the container image built from this repo. They are tied together only by an image reference and the controller's HTTP contract.

```mermaid
flowchart LR
    H["hopper<br/>controller/ source + Dockerfile"] -->|podman build + push| AR["Artifact Registry"]
    AR --> CR["Cloud Run controller"]
    V["vuur<br/>Terraform module"] -->|controller_image| AR
    V -->|creates| CR
```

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

## Build and test

```bash
. "$HOME/.cargo/env"
cd controller
cargo test            # 18 offline unit tests with a mock ComputeClient
cargo clippy && cargo fmt --check

# Cloud Run is x86, so build for amd64 (first build under emulation on Apple Silicon: ~14 min, cached: ~4 min)
podman build --platform linux/amd64 -t <image> .
```

Pushing the image and deploying it is covered in `docs/runbook.md` in the `vuur` repo.

## Status

Deployed and tested live as image `v0.2.2` (the crate version in `Cargo.toml` still reads `0.2.0`). Not built yet: `/v1/events/pubsub` (Pub/Sub safety net), Haversine region ordering (`regions.rs`), anti-thrashing, circuit breaker, stale-VM cleanup. See `docs/plan.md` in the `workspace` repo for the phase checklist.
