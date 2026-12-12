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

## Build, test and release

```bash
. "$HOME/.cargo/env"
cd controller
cargo test            # 18 offline unit tests with a mock ComputeClient
cargo clippy --all-targets -- -D warnings && cargo fmt --check
cargo check --locked --all-targets   # also enforces [lints.cargo] unused_dependencies = "deny"
cargo install cargo-machete --locked && cargo machete   # source scan for unused dependencies

# Local image build (Cloud Run is x86, so build for amd64; on Apple Silicon this runs under emulation, ~14 min first, ~4 min cached)
podman build --platform linux/amd64 -t <image> .
```

Releases are built by GitHub Actions and published to the GitHub Container Registry as `ghcr.io/huppelvuur/hopper:<version>`, where `<version>` is the `version` in `controller/Cargo.toml`.

```mermaid
flowchart LR
    PR["Pull request<br/>touching controller/"] --> L["lint.yaml<br/>fmt, clippy, unused dependencies"]
    PR --> T["pr-test.yaml<br/>build, test,<br/>container build (no push), cargo audit"]
    PR --> S["check-semver.yaml<br/>bump patch in Cargo.toml + Cargo.lock<br/>if not ahead of latest X.Y.Z tag"]
    PR -->|merge to main| B["controller-build-push.yaml"]
    B -->|push, skipped if tag exists| G["ghcr.io/huppelvuur/hopper:X.Y.Z + latest"]
    B -->|create git tag X.Y.Z| S
    G -->|image reference| V["vuur: controller_image"]
    V --> CR["Cloud Run"]
```

| Workflow | Trigger | What it does |
| :--- | :--- | :--- |
| `lint.yaml` | PR to `main` and push to `main`, touching `controller/` | `cargo fmt --check`, `clippy -D warnings`, `cargo check --locked` (which fails on an unused dependency through `[lints.cargo] unused_dependencies = "deny"` and on a stale `Cargo.lock`), and `cargo machete`. |
| `pr-test.yaml` | PR to `main` touching `controller/` | Build, tests, a container build tagged `ci` that is not pushed, and `cargo audit`. |
| `check-semver.yaml` | PR to `main` touching `controller/` | Compares `controller/Cargo.toml` with the latest `X.Y.Z` git tag. If it is not ahead, commits a patch bump (and the matching `Cargo.lock` entry) to the PR branch. Edit the version yourself first for a minor or major bump. |
| `controller-build-push.yaml` | Push to `main` touching `controller/` | Builds `controller/Dockerfile`, pushes `:<version>` and a moving `:latest` to ghcr.io, then creates the git tag `<version>`. An existing version tag is never overwritten (`latest` follows the newest version). |

The image is pulled by Cloud Run straight from ghcr.io, which works for **public** packages (Cloud Run caches them for up to an hour). A package is private when first published, so after the first successful push set it to public once: GitHub org **Huppelvuur** -> Packages -> `hopper` -> Package settings -> Change visibility. The `org.opencontainers.image.source` label links the package to this repository. If the package ever has to stay private, use an Artifact Registry remote repository for `ghcr.io` instead.

Deploying the image is covered in `docs/runbook.md` in the `vuur` repo.

### Build caching in CI

GitHub runners are fresh machines, so nothing is cached on them. The image build uses BuildKit's GitHub Actions cache backend (`cache-from/cache-to: type=gha,mode=max`), which stores layers in GitHub's cache service. Every run, on any runner, can restore them. Branch rules apply: a PR build can read what `main` cached, but `main` cannot read a PR branch's cache.

The slow layer is the one that compiles the dependencies. It only stays cached if its inputs do not change, but `check-semver` bumps `version` in `Cargo.toml` and `Cargo.lock` on every release. So the `Dockerfile` first runs a small `manifest` stage that rewrites the package version to `0.0.0` (and relaxes the unused-dependency lint for the stub build), and the dependency layer copies only that output. BuildKit keys `COPY --from` on file content, so a version bump alone is a cache hit and only the controller's own code is rebuilt. The cache is invalidated when a dependency changes.

The Rust jobs restore `~/.cargo` and `target/` with `actions/cache` (keyed on `Cargo.lock`, with a prefix fallback), and `cargo-machete` and `cargo-audit` are installed as prebuilt binaries by `taiki-e/install-action` instead of being compiled on every run.

## Status

Deployed and tested live as version `0.2.2` (so far built by hand and pushed to Artifact Registry; the workflows above publish to ghcr.io). Not built yet: `/v1/events/pubsub` (Pub/Sub safety net), Haversine region ordering (`regions.rs`), anti-thrashing, circuit breaker, stale-VM cleanup. See `docs/plan.md` in the `workspace` repo for the phase checklist.
