use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Config {
    pub project_id: String,
    pub workload: String,
    /// Instance template path, e.g. `projects/<p>/global/instanceTemplates/<name>`.
    pub template: String,
    /// Ordered fallback zones: same zone first, then siblings, then other regions.
    pub candidate_zones: Vec<String>,
    pub paused: bool,
    pub insert_timeout: Duration,
    pub wait_timeout: Duration,
    pub port: u16,
}

fn required(key: &str) -> Result<String, String> {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => Ok(v.trim().to_string()),
        _ => Err(format!("missing required env var {key}")),
    }
}

fn secs(key: &str, default: u64) -> Duration {
    let v = std::env::var(key).ok().and_then(|v| v.parse().ok());
    Duration::from_secs(v.unwrap_or(default))
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let candidate_zones = parse_zones(&required("CANDIDATE_ZONES")?);
        if candidate_zones.is_empty() {
            return Err("CANDIDATE_ZONES is empty".into());
        }
        Ok(Self {
            project_id: required("PROJECT_ID")?,
            workload: required("WORKLOAD")?,
            template: required("TEMPLATE")?,
            candidate_zones,
            paused: std::env::var("PAUSED").map(|v| v == "true").unwrap_or(false),
            insert_timeout: secs("INSERT_TIMEOUT_SECS", 30),
            wait_timeout: secs("WAIT_TIMEOUT_SECS", 45),
            port: std::env::var("PORT").ok().and_then(|v| v.parse().ok()).unwrap_or(8080),
        })
    }
}

pub fn parse_zones(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|z| !z.is_empty())
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_trims_zone_list() {
        assert_eq!(parse_zones(" a-1 , b-2,,c-3 "), vec!["a-1", "b-2", "c-3"]);
        assert!(parse_zones(" , ").is_empty());
    }
}
