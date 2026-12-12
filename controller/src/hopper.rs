use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::gcp::{ComputeClient, CreateResult, Failure};

#[derive(Debug, Clone)]
pub struct Dying {
    pub id: String,
    pub zone: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    Paused,
    AlreadyCovered {
        active: Vec<String>,
    },
    Created {
        name: String,
        zone: String,
        skipped_zones: Vec<String>,
    },
}

#[derive(Debug, PartialEq)]
pub enum HopError {
    /// Misconfiguration or auth failure: retrying will not help.
    Fatal(String),
    /// Every candidate zone failed (e.g. stockout everywhere): worth retrying later.
    Exhausted { tried: Vec<String> },
}

pub struct Hopper<C> {
    client: C,
    workload: String,
    zones: Vec<String>,
    paused: bool,
}

impl<C: ComputeClient> Hopper<C> {
    pub fn new(client: C, workload: String, zones: Vec<String>, paused: bool) -> Self {
        Self {
            client,
            workload,
            zones,
            paused,
        }
    }

    /// Ensures a healthy VM exists besides the dying one. Used by both `/v1/hop` (with the dying
    /// VM) and `/v1/reconcile` (without). GCE labels are the only state, so it is idempotent.
    pub async fn ensure(&self, dying: Option<Dying>, reason: &str) -> Result<Outcome, HopError> {
        if self.paused {
            tracing::info!(reason, "paused, doing nothing");
            return Ok(Outcome::Paused);
        }

        let instances = self
            .client
            .list_instances(&self.workload)
            .await
            .map_err(HopError::Fatal)?;
        let dying_id = dying.as_ref().map(|d| d.id.as_str());
        let active: Vec<String> = instances
            .iter()
            .filter(|i| i.is_active() && Some(i.id.as_str()) != dying_id)
            .map(|i| i.name.clone())
            .collect();
        if !active.is_empty() {
            tracing::info!(reason, ?active, "already covered");
            return Ok(Outcome::AlreadyCovered { active });
        }

        let name = new_name(&self.workload);
        let mut labels = BTreeMap::from([
            ("managed-by".to_string(), "huppelvuur".to_string()),
            ("huppelvuur-workload".to_string(), self.workload.clone()),
        ]);
        if let Some(d) = &dying {
            labels.insert("huppelvuur-predecessor".to_string(), d.id.clone());
        }

        let mut skipped = Vec::new();
        for zone in plan_zones(&self.zones, dying.as_ref().and_then(|d| d.zone.as_deref())) {
            match self.client.create_instance(&zone, &name, &labels).await {
                CreateResult::Created => {
                    tracing::info!(reason, %name, %zone, ?skipped, "hop ok");
                    return Ok(Outcome::Created {
                        name,
                        zone,
                        skipped_zones: skipped,
                    });
                }
                CreateResult::Failed(Failure::Zone(msg)) => {
                    tracing::warn!(%zone, error = %msg, "zone failed, trying next");
                    skipped.push(zone);
                }
                CreateResult::Failed(Failure::Fatal(msg)) => {
                    tracing::error!(%zone, error = %msg, "fatal error, aborting hop");
                    return Err(HopError::Fatal(msg));
                }
            }
        }
        Err(HopError::Exhausted { tried: skipped })
    }
}

/// Same zone as the dying VM first (if it is a candidate), then the configured order.
pub fn plan_zones(candidates: &[String], dying_zone: Option<&str>) -> Vec<String> {
    match dying_zone {
        Some(z) if candidates.iter().any(|c| c == z) => std::iter::once(z.to_string())
            .chain(candidates.iter().filter(|c| *c != z).cloned())
            .collect(),
        _ => candidates.to_vec(),
    }
}

fn new_name(workload: &str) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("hv-{workload}-{}-{:04x}", now.as_secs(), now.subsec_nanos() & 0xffff)
        .chars()
        .take(63)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcp::Instance;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Mock {
        instances: Vec<Instance>,
        zone_results: HashMap<String, CreateResult>,
        calls: Mutex<Vec<String>>,
    }

    impl ComputeClient for Mock {
        async fn list_instances(&self, _: &str) -> Result<Vec<Instance>, String> {
            Ok(self.instances.clone())
        }
        async fn create_instance(&self, zone: &str, _: &str, _: &BTreeMap<String, String>) -> CreateResult {
            self.calls.lock().unwrap().push(zone.to_string());
            self.zone_results.get(zone).cloned().unwrap_or(CreateResult::Created)
        }
    }

    fn inst(id: &str, status: &str) -> Instance {
        Instance {
            id: id.into(),
            name: format!("vm-{id}"),
            zone: "z".into(),
            status: status.into(),
        }
    }

    fn zones() -> Vec<String> {
        ["asia-south2-c", "asia-south2-a", "asia-south1-a"]
            .map(String::from)
            .to_vec()
    }

    fn dying(zone: &str) -> Option<Dying> {
        Some(Dying {
            id: "1".into(),
            zone: Some(zone.into()),
        })
    }

    fn hopper(mock: Mock) -> Hopper<Mock> {
        Hopper::new(mock, "poc".into(), zones(), false)
    }

    #[tokio::test]
    async fn plan_puts_dying_zone_first() {
        assert_eq!(plan_zones(&zones(), Some("asia-south1-a"))[0], "asia-south1-a");
        assert_eq!(plan_zones(&zones(), Some("elsewhere")), zones());
        assert_eq!(plan_zones(&zones(), None), zones());
    }

    #[tokio::test]
    async fn hop_creates_in_dying_zone_when_nothing_else_runs() {
        let h = hopper(Mock {
            instances: vec![inst("1", "RUNNING")],
            ..Default::default()
        });
        let out = h.ensure(dying("asia-south2-a"), "t").await.unwrap();
        assert!(matches!(out, Outcome::Created { ref zone, .. } if zone == "asia-south2-a"));
    }

    #[tokio::test]
    async fn duplicate_trigger_is_already_covered_with_zero_writes() {
        let h = hopper(Mock {
            instances: vec![inst("1", "RUNNING"), inst("2", "STAGING")],
            ..Default::default()
        });
        let out = h.ensure(dying("asia-south2-c"), "t").await.unwrap();
        assert_eq!(
            out,
            Outcome::AlreadyCovered {
                active: vec!["vm-2".into()]
            }
        );
        assert!(h.client.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn terminated_leftovers_do_not_count_as_coverage() {
        let h = hopper(Mock {
            instances: vec![inst("2", "TERMINATED"), inst("3", "STOPPING")],
            ..Default::default()
        });
        assert!(matches!(h.ensure(None, "t").await.unwrap(), Outcome::Created { .. }));
    }

    #[tokio::test]
    async fn stockout_falls_back_to_next_zone() {
        let mut mock = Mock::default();
        mock.zone_results.insert(
            "asia-south2-c".into(),
            CreateResult::Failed(Failure::Zone("stockout".into())),
        );
        let h = hopper(mock);
        let out = h.ensure(dying("asia-south2-c"), "t").await.unwrap();
        match out {
            Outcome::Created {
                zone, skipped_zones, ..
            } => {
                assert_eq!(zone, "asia-south2-a");
                assert_eq!(skipped_zones, vec!["asia-south2-c"]);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn fatal_error_aborts_without_trying_more_zones() {
        let mut mock = Mock::default();
        mock.zone_results.insert(
            "asia-south2-c".into(),
            CreateResult::Failed(Failure::Fatal("iam".into())),
        );
        let h = hopper(mock);
        assert_eq!(h.ensure(None, "t").await, Err(HopError::Fatal("iam".into())));
        assert_eq!(h.client.calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn every_zone_failing_reports_exhausted() {
        let mut mock = Mock::default();
        for z in zones() {
            mock.zone_results
                .insert(z, CreateResult::Failed(Failure::Zone("x".into())));
        }
        let h = hopper(mock);
        assert_eq!(h.ensure(None, "t").await, Err(HopError::Exhausted { tried: zones() }));
    }

    #[tokio::test]
    async fn paused_does_nothing() {
        let h = Hopper::new(Mock::default(), "poc".into(), zones(), true);
        assert_eq!(h.ensure(None, "t").await, Ok(Outcome::Paused));
        assert!(h.client.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn reconcile_is_a_noop_when_a_vm_is_running() {
        let h = hopper(Mock {
            instances: vec![inst("9", "RUNNING")],
            ..Default::default()
        });
        assert!(matches!(
            h.ensure(None, "reconcile").await.unwrap(),
            Outcome::AlreadyCovered { .. }
        ));
    }

    #[test]
    fn names_are_valid_gce_names() {
        let n = new_name("poc");
        assert!(n.starts_with("hv-poc-") && n.len() <= 63);
    }
}
