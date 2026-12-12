use std::collections::BTreeMap;
use std::future::Future;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::config::Config;

const COMPUTE: &str = "https://compute.googleapis.com/compute/v1";
const TOKEN_URL: &str = "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token";

pub const ACTIVE_STATUSES: [&str; 3] = ["PROVISIONING", "STAGING", "RUNNING"];

#[derive(Debug, Clone, PartialEq)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub zone: String,
    pub status: String,
}

impl Instance {
    pub fn is_active(&self) -> bool {
        ACTIVE_STATUSES.contains(&self.status.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// This zone cannot serve the request (stockout, unknown zone, ...): try the next one.
    Zone(String),
    /// Auth/config problem: trying more zones will not help.
    Fatal(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum CreateResult {
    Created,
    Failed(Failure),
}

pub trait ComputeClient: Send + Sync + 'static {
    /// All instances labelled `huppelvuur-workload=<workload>`, in any state.
    fn list_instances(&self, workload: &str) -> impl Future<Output = Result<Vec<Instance>, String>> + Send;

    /// Insert from the global instance template and confirm capacity via the zone operation.
    fn create_instance(
        &self,
        zone: &str,
        name: &str,
        labels: &BTreeMap<String, String>,
    ) -> impl Future<Output = CreateResult> + Send;
}

fn error_message(body: &Value) -> String {
    body["error"]["message"].as_str().unwrap_or("unknown error").to_string()
}

/// Classifies a synchronous HTTP error from `instances.insert` / `operations.wait`.
pub fn classify_http_error(status: u16, body: &Value) -> Failure {
    let msg = format!("http {status}: {}", error_message(body));
    let location_violation = body["error"]["details"]
        .as_array()
        .map(|d| d.iter().any(|e| e["reason"] == "LOCATION_POLICY_VIOLATED"))
        .unwrap_or(false);
    let mentions_template = msg.to_lowercase().contains("instancetemplate");
    match status {
        403 if location_violation => Failure::Zone(msg),
        401 | 403 => Failure::Fatal(msg),
        400 | 404 if mentions_template => Failure::Fatal(msg),
        400 | 404 | 409 | 429 | 500..=599 => Failure::Zone(msg),
        _ => Failure::Fatal(msg),
    }
}

/// Inspects a finished zone operation. `None` means the operation succeeded.
pub fn classify_operation_errors(op: &Value) -> Option<Failure> {
    let errors = op["error"]["errors"].as_array().filter(|e| !e.is_empty())?;
    let summary: Vec<String> = errors
        .iter()
        .map(|e| {
            format!(
                "{}: {}",
                e["code"].as_str().unwrap_or("?"),
                e["message"].as_str().unwrap_or("")
            )
        })
        .collect();
    let fatal = errors.iter().any(|e| {
        let code = e["code"].as_str().unwrap_or("");
        code.contains("PERMISSION") || code.contains("INVALID")
    });
    let msg = summary.join("; ");
    Some(if fatal { Failure::Fatal(msg) } else { Failure::Zone(msg) })
}

pub struct GceClient {
    http: reqwest::Client,
    project: String,
    template: String,
    insert_timeout: Duration,
    wait_timeout: Duration,
    token: Mutex<Option<(String, Instant)>>,
}

impl GceClient {
    pub fn new(cfg: &Config) -> Self {
        Self {
            http: reqwest::Client::new(),
            project: cfg.project_id.clone(),
            template: cfg.template.clone(),
            insert_timeout: cfg.insert_timeout,
            wait_timeout: cfg.wait_timeout,
            token: Mutex::new(None),
        }
    }

    async fn token(&self) -> Result<String, String> {
        let mut cached = self.token.lock().await;
        if let Some((tok, expiry)) = cached.as_ref() {
            if *expiry > Instant::now() + Duration::from_secs(60) {
                return Ok(tok.clone());
            }
        }
        let resp = self
            .http
            .get(TOKEN_URL)
            .header("Metadata-Flavor", "Google")
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| format!("metadata token request failed: {e}"))?;
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("metadata token decode failed: {e}"))?;
        let tok = body["access_token"]
            .as_str()
            .ok_or("no access_token in metadata response")?
            .to_string();
        let ttl = body["expires_in"].as_u64().unwrap_or(300);
        *cached = Some((tok.clone(), Instant::now() + Duration::from_secs(ttl)));
        Ok(tok)
    }
}

impl ComputeClient for GceClient {
    async fn list_instances(&self, workload: &str) -> Result<Vec<Instance>, String> {
        let token = self.token().await?;
        let mut out = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut req = self
                .http
                .get(format!("{COMPUTE}/projects/{}/aggregated/instances", self.project))
                .bearer_auth(&token)
                .timeout(Duration::from_secs(20))
                .query(&[("filter", format!("labels.huppelvuur-workload={workload}"))]);
            if let Some(p) = &page {
                req = req.query(&[("pageToken", p)]);
            }
            let resp = req.send().await.map_err(|e| format!("aggregatedList failed: {e}"))?;
            let status = resp.status();
            let body: Value = resp
                .json()
                .await
                .map_err(|e| format!("aggregatedList decode failed: {e}"))?;
            if !status.is_success() {
                return Err(format!(
                    "aggregatedList http {}: {}",
                    status.as_u16(),
                    error_message(&body)
                ));
            }
            if let Some(items) = body["items"].as_object() {
                for scope in items.values() {
                    for inst in scope["instances"].as_array().into_iter().flatten() {
                        out.push(Instance {
                            id: inst["id"].as_str().unwrap_or_default().to_string(),
                            name: inst["name"].as_str().unwrap_or_default().to_string(),
                            zone: inst["zone"]
                                .as_str()
                                .unwrap_or_default()
                                .rsplit('/')
                                .next()
                                .unwrap_or_default()
                                .to_string(),
                            status: inst["status"].as_str().unwrap_or_default().to_string(),
                        });
                    }
                }
            }
            match body["nextPageToken"].as_str() {
                Some(next) => page = Some(next.to_string()),
                None => return Ok(out),
            }
        }
    }

    async fn create_instance(&self, zone: &str, name: &str, labels: &BTreeMap<String, String>) -> CreateResult {
        let token = match self.token().await {
            Ok(t) => t,
            Err(e) => return CreateResult::Failed(Failure::Fatal(e)),
        };
        let base = format!("{COMPUTE}/projects/{}/zones/{zone}", self.project);

        let resp = self
            .http
            .post(format!("{base}/instances"))
            .query(&[("sourceInstanceTemplate", &self.template)])
            .bearer_auth(&token)
            .timeout(self.insert_timeout)
            .json(&json!({ "name": name, "labels": labels }))
            .send()
            .await;
        let resp = match resp {
            Ok(r) => r,
            Err(e) => return CreateResult::Failed(Failure::Zone(format!("insert request failed: {e}"))),
        };
        let status = resp.status().as_u16();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return CreateResult::Failed(classify_http_error(status, &body));
        }
        let Some(op) = body["name"].as_str() else {
            return CreateResult::Failed(Failure::Fatal("insert response has no operation name".into()));
        };

        // Stockouts such as ZONE_RESOURCE_POOL_EXHAUSTED only surface in the operation result.
        let waited = self
            .http
            .post(format!("{base}/operations/{op}/wait"))
            .bearer_auth(&token)
            .timeout(self.wait_timeout)
            .json(&json!({}))
            .send()
            .await;
        let resp = match waited {
            Ok(r) => r,
            Err(e) => {
                // Capacity is unconfirmed; retrying elsewhere could create a duplicate VM.
                tracing::warn!(zone, name, error = %e, "operation wait did not finish, assuming created");
                return CreateResult::Created;
            }
        };
        let status = resp.status().as_u16();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            // The insert was accepted, so the VM may exist; do not fall through to another zone.
            tracing::warn!(zone, name, status, body = %body, "operation wait failed, assuming created");
            return CreateResult::Created;
        }
        match classify_operation_errors(&body) {
            Some(failure) => CreateResult::Failed(failure),
            None => CreateResult::Created,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_zone_403_is_zone_failure_not_fatal() {
        let body = json!({"error": {"code": 403, "message": "Permission denied on 'locations/x'",
            "details": [{"reason": "LOCATION_POLICY_VIOLATED"}]}});
        assert!(matches!(classify_http_error(403, &body), Failure::Zone(_)));
    }

    #[test]
    fn plain_iam_403_and_401_are_fatal() {
        let body = json!({"error": {"code": 403, "message": "Required compute.instances.create"}});
        assert!(matches!(classify_http_error(403, &body), Failure::Fatal(_)));
        assert!(matches!(classify_http_error(401, &json!({})), Failure::Fatal(_)));
    }

    #[test]
    fn missing_template_is_fatal_but_missing_machine_type_is_zone_local() {
        let tpl = json!({"error": {"message": "The resource 'projects/p/global/instanceTemplates/t' was not found"}});
        let mt = json!({"error": {"message": "Machine type f1-micro does not exist in zone x"}});
        assert!(matches!(classify_http_error(404, &tpl), Failure::Fatal(_)));
        assert!(matches!(classify_http_error(400, &mt), Failure::Zone(_)));
    }

    #[test]
    fn throttling_and_server_errors_try_next_zone() {
        assert!(matches!(classify_http_error(429, &json!({})), Failure::Zone(_)));
        assert!(matches!(classify_http_error(503, &json!({})), Failure::Zone(_)));
    }

    #[test]
    fn stockout_in_operation_result_is_zone_failure() {
        let op = json!({"status": "DONE", "error": {"errors": [
            {"code": "ZONE_RESOURCE_POOL_EXHAUSTED", "message": "no capacity"}]}});
        assert!(matches!(classify_operation_errors(&op), Some(Failure::Zone(_))));
    }

    #[test]
    fn invalid_or_permission_operation_errors_are_fatal() {
        let op = json!({"error": {"errors": [{"code": "INVALID_FIELD_VALUE", "message": "bad"}]}});
        assert!(matches!(classify_operation_errors(&op), Some(Failure::Fatal(_))));
    }

    #[test]
    fn clean_operation_is_success() {
        assert_eq!(classify_operation_errors(&json!({"status": "DONE"})), None);
        assert_eq!(classify_operation_errors(&json!({"error": {"errors": []}})), None);
    }
}
