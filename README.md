# Huppelvuur

> **Huppelvuur** *(Dutch: **huppelen** — to hop, skip + **vuur** — fire, flame)* — literally **"hopping fire"**: a small flame that leaps to a fresh spot before the ground beneath it goes out.

**Huppelvuur** is a modular, near-zero-overhead GCP Spot VM hopping system. Whenever Google Cloud issues a Spot VM preemption notice (up to **120 seconds** before ACPI shutdown via `preemption_notice_duration`, plus the 30-second shutdown period), Huppelvuur proactively ignites an identical replacement VM in the same zone first—falling back to other zones in the region only if capacity is unavailable, and then cascading outward to the nearest GCP regions by geographic distance—while completely abstracting away the workload's `startup.sh`.

## Repositories

Huppelvuur is split in two repositories:

| Repo | Role |
| :--- | :--- |
| **`hopper`** (this repo) | The hopping engine: the Rust Cloud Run controller (`controller/`), the v0.1 live spike (`poc/`), and the architecture, plan, and research docs. |
| **`vuur`** | The deploy side: the reusable Terraform module `modules/gcp-huppelvuur`, the in-VM scripts, example workloads, and the operations runbook. |

```mermaid
flowchart LR
    H["hopper<br/>controller source + docs"] -->|podman build + push image| AR["Artifact Registry"]
    V["vuur<br/>Terraform module + examples"] -->|controller_image| AR
    V -->|creates| CR["Cloud Run controller<br/>+ Scheduler + template"]
    AR --> CR
```

## Key Ideas

* **Proactive Warm Hopping:** Uses GCP's 120-second preemption notice (plus `shutdown-script` backup) with an in-VM watcher that triggers a lightweight **Rust** controller on **Cloud Run**, so the next VM boots before the current one shuts down.
* **Hourly Reconciler:** Cloud Scheduler calls the controller every hour so a VM is running even if nothing has hopped.
* **Control-Plane Safety Net *(planned)*:** A Cloud Logging Sink + Pub/Sub Push subscription to catch `compute.instances.preempted` audit logs, so the flame revives even if a VM dies silently.
* **Layered Distance Fallback:** Tries the same (preferred) zone first, falls back to sibling zones in the preferred region when that zone lacks spot availability, and then cascades to further zones. Ordering by geographic (Haversine) distance is planned; today it is an explicit ordered zone list.
* **Workload Abstraction:** Plug in any stateless `startup.sh` and VM spec via the reusable Terraform module in `vuur`.
* **Low Cost:** Designed to keep control-plane overhead at **~$0.00/month** inside GCP's Always Free tier.

## Documentation

* [`docs/plan.md`](docs/plan.md) — Full architecture, layered region fallback design, IAM model, cost breakdown, phased roadmap, and the live results of v0.2.
* [`docs/mvp.md`](docs/mvp.md) — The v0.1 PoC spike (no Cloud Run) and its live run results.
* [`docs/prior-art.md`](docs/prior-art.md) — Research comparing GCP native offerings and open-source Spot VM recovery tools.
* [`docs/ideas.md`](docs/ideas.md) — Parking lot for ideas not yet in the plan (for example replica reconciliation).
* Deploy and operate: see `docs/runbook.md` in the `vuur` repo.

## Current Status

| Version | What | State |
| :--- | :--- | :--- |
| v0.1 (`poc/`) | In-VM self-replication through the Compute API | Done and tested live (same-zone, sibling-zone and cross-region hops). |
| v0.2 (`controller/` + `vuur`) | Rust controller on Cloud Run, hourly reconcile, VM calls `/v1/hop` with an OIDC token | Deployed. A live preemption test hopped to a new VM and cleaned up the old one. `shutdown-script`, a real stockout and the Pub/Sub safety net are not yet tested or built. |

See [`docs/plan.md`](docs/plan.md) for the phase checklist.
