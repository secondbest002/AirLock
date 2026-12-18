use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageBucket {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub estimated_cost_usd: f64,
    #[serde(default)]
    pub request_count: u64,
}

impl UsageBucket {
    pub fn add(&mut self, usage: &TokenUsage, cost_usd: f64) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(usage.prompt_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(usage.cached_tokens);
        self.total_tokens = self.total_tokens.saturating_add(usage.total_tokens);
        self.estimated_cost_usd += cost_usd;
        self.request_count = self.request_count.saturating_add(1);
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuotaConfig {
    #[serde(default)]
    pub session_soft_warn_usd: Option<f64>,
    #[serde(default)]
    pub session_hard_cap_usd: Option<f64>,
    #[serde(default)]
    pub daily_workspace_cap_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum QuotaCheckOutcome {
    Ok,
    SoftWarn {
        current_usd: f64,
        limit_usd: f64,
        scope: String,
    },
    HardCapExceeded {
        current_usd: f64,
        limit_usd: f64,
        scope: String,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedLedger {
    #[serde(default)]
    daily_by_workspace: HashMap<String, HashMap<String, UsageBucket>>,
    #[serde(default)]
    quota: QuotaConfig,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UsageLedgerSummary {
    pub today_date: String,
    pub workspace_today: UsageBucket,
    pub total_today: UsageBucket,
    pub active_sessions: HashMap<String, UsageBucket>,
    pub quota: QuotaConfig,
}

pub struct UsageLedger {
    persist_path: Option<PathBuf>,
    state: Mutex<PersistedLedger>,
    sessions: Mutex<HashMap<String, UsageBucket>>,
}

const MAX_USAGE_SESSIONS: usize = 200;
const USAGE_RETENTION_DAYS: i64 = 90;

fn write_ledger_atomic(path: &std::path::Path, json_str: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let pid = std::process::id();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = path.with_extension(format!("json.{pid}.{nonce}.tmp"));
    if std::fs::write(&tmp, json_str).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::write(path, json_str);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

impl UsageLedger {
    pub fn new_none() -> Self {
        Self {
            persist_path: None,
            state: Mutex::new(PersistedLedger::default()),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn new_persistent(data_dir: PathBuf) -> Self {
        let path = data_dir.join("usage_ledger.json");
        let loaded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PersistedLedger>(&raw).ok())
            .unwrap_or_default();
        Self {
            persist_path: Some(path),
            state: Mutex::new(loaded),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn today_key() -> String {
        Local::now().format("%Y-%m-%d").to_string()
    }

    fn save_locked(&self, ledger: &PersistedLedger) {
        let Some(path) = self.persist_path.clone() else {
            return;
        };
        if let Ok(json_str) = serde_json::to_string_pretty(ledger) {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || write_ledger_atomic(&path, &json_str));
            } else {
                write_ledger_atomic(&path, &json_str);
            }
        }
    }

    pub fn record_usage(
        &self,
        workspace_alias: &str,
        session_id: &str,
        model: &str,
        usage: &TokenUsage,
    ) -> QuotaCheckOutcome {
        let cost = estimate_cost_usd(model, usage);
        let ws = workspace_alias.trim().trim_start_matches('@').to_string();
        let ws_key = if ws.is_empty() {
            "default".to_string()
        } else {
            ws
        };
        let today = Self::today_key();
        let cutoff = (Local::now() - chrono::Duration::days(USAGE_RETENTION_DAYS))
            .format("%Y-%m-%d")
            .to_string();

        {
            let mut ledger = self.state.lock().unwrap_or_else(|e| e.into_inner());
            ledger.daily_by_workspace.retain(|day, _| day.as_str() >= cutoff.as_str());
            let day_map = ledger.daily_by_workspace.entry(today.clone()).or_default();
            day_map.entry(ws_key.clone()).or_default().add(usage, cost);
            self.save_locked(&ledger);
        }

        if !session_id.trim().is_empty() {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let sid = session_id.trim().to_string();
            if !sessions.contains_key(&sid) && sessions.len() >= MAX_USAGE_SESSIONS {
                if let Some(evict_key) = sessions.keys().next().cloned() {
                    sessions.remove(&evict_key);
                }
            }
            sessions.entry(sid).or_default().add(usage, cost);
        }

        self.check_quota(&ws_key, session_id)
    }

    pub fn check_quota(&self, workspace_alias: &str, session_id: &str) -> QuotaCheckOutcome {
        let ws = workspace_alias.trim().trim_start_matches('@');
        let ws_key = if ws.is_empty() { "default" } else { ws };
        let today = Self::today_key();

        let (quota, ws_cost) = {
            let ledger = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let ws_usd = ledger
                .daily_by_workspace
                .get(&today)
                .and_then(|m| m.get(ws_key))
                .map(|b| b.estimated_cost_usd)
                .unwrap_or(0.0);
            (ledger.quota.clone(), ws_usd)
        };

        let session_cost = if session_id.trim().is_empty() {
            0.0
        } else {
            self.sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(session_id.trim())
                .map(|b| b.estimated_cost_usd)
                .unwrap_or(0.0)
        };

        if let Some(cap) = quota.session_hard_cap_usd.filter(|&c| c > 0.0) {
            if session_cost >= cap {
                return QuotaCheckOutcome::HardCapExceeded {
                    current_usd: session_cost,
                    limit_usd: cap,
                    scope: "session".to_string(),
                };
            }
        }
        if let Some(cap) = quota.daily_workspace_cap_usd.filter(|&c| c > 0.0) {
            if ws_cost >= cap {
                return QuotaCheckOutcome::HardCapExceeded {
                    current_usd: ws_cost,
                    limit_usd: cap,
                    scope: format!("workspace:@{ws_key}"),
                };
            }
        }
        if let Some(warn) = quota.session_soft_warn_usd.filter(|&w| w > 0.0) {
            if session_cost >= warn {
                return QuotaCheckOutcome::SoftWarn {
                    current_usd: session_cost,
                    limit_usd: warn,
                    scope: "session".to_string(),
                };
            }
        }
        QuotaCheckOutcome::Ok
    }

    pub fn update_quota(&self, quota: QuotaConfig) {
        let mut ledger = self.state.lock().unwrap_or_else(|e| e.into_inner());
        ledger.quota = quota;
        self.save_locked(&ledger);
    }

    pub fn summary_for_workspace(&self, workspace_alias: &str) -> UsageLedgerSummary {
        let ws = workspace_alias.trim().trim_start_matches('@');
        let ws_key = if ws.is_empty() { "default" } else { ws };
        let today = Self::today_key();

        let (workspace_today, total_today, quota) = {
            let ledger = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let day_map = ledger.daily_by_workspace.get(&today);
            let ws_bucket = day_map
                .and_then(|m| m.get(ws_key))
                .cloned()
                .unwrap_or_default();
            let mut total = UsageBucket::default();
            if let Some(map) = day_map {
                for b in map.values() {
                    total.prompt_tokens = total.prompt_tokens.saturating_add(b.prompt_tokens);
                    total.output_tokens = total.output_tokens.saturating_add(b.output_tokens);
                    total.cached_tokens = total.cached_tokens.saturating_add(b.cached_tokens);
                    total.total_tokens = total.total_tokens.saturating_add(b.total_tokens);
                    total.estimated_cost_usd += b.estimated_cost_usd;
                    total.request_count = total.request_count.saturating_add(b.request_count);
                }
            }
            (ws_bucket, total, ledger.quota.clone())
        };

        let active_sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        UsageLedgerSummary {
            today_date: today,
            workspace_today,
            total_today,
            active_sessions,
            quota,
        }
    }
}

/// Estimates USD cost per 1M tokens (input, output, cached_input_multiplier=0.25).
/// Returns 0.0 for local/unknown models so custom providers are never blocked.
pub fn estimate_cost_usd(model: &str, usage: &TokenUsage) -> f64 {
    let m = model.trim().to_ascii_lowercase();
    let (input_per_m, output_per_m) = if m.contains("gemini-2.5-pro") || m.contains("gemini-3-pro") {
        (1.25, 10.0)
    } else if m.contains("gemini-2.5-flash-lite") {
        (0.10, 0.40)
    } else if m.contains("gemini-2.5-flash") || m.contains("gemini-3-flash") {
        (0.30, 2.50)
    } else if m.contains("gemini-2.0-flash") {
        (0.10, 0.40)
    } else if m.contains("claude-opus") {
        (15.0, 75.0)
    } else if m.contains("claude-sonnet") {
        (3.0, 15.0)
    } else if m.contains("claude-haiku") {
        (0.80, 4.0)
    } else if m.contains("gpt-4o-mini") {
        (0.15, 0.60)
    } else if m.contains("gpt-4o") {
        (2.50, 10.0)
    } else if m.contains("deepseek") {
        (0.27, 1.10)
    } else {
        return 0.0;
    };

    let cached = usage.cached_tokens.min(usage.prompt_tokens);
    let uncached = usage.prompt_tokens.saturating_sub(cached);
    let input_cost =
        ((uncached as f64) * input_per_m + (cached as f64) * (input_per_m * 0.25)) / 1_000_000.0;
    let output_cost = ((usage.output_tokens as f64) * output_per_m) / 1_000_000.0;
    input_cost + output_cost
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_estimate_cost_usd_accounts_for_cached_discount_and_unknown_models() {
        let usage = TokenUsage {
            prompt_tokens: 1_000_000,
            output_tokens: 100_000,
            cached_tokens: 800_000,
            total_tokens: 1_100_000,
        };
        // claude-sonnet: 200k uncached @ $3/M = $0.60; 800k cached @ $0.75/M = $0.60; 100k out @ $15/M = $1.50 => $2.70
        let cost = estimate_cost_usd("claude-sonnet-4-5", &usage);
        assert!((cost - 2.70).abs() < 1e-6, "expected 2.70, got {cost}");
        assert_eq!(estimate_cost_usd("qwen2.5-coder:7b", &usage), 0.0);
    }

    #[test]
    fn test_usage_ledger_persistence_and_soft_hard_quota_enforcement() {
        let temp_dir = std::env::temp_dir().join("smart_mcp_usage_ledger_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let ledger = UsageLedger::new_persistent(temp_dir.clone());
        ledger.update_quota(QuotaConfig {
            session_soft_warn_usd: Some(0.50),
            session_hard_cap_usd: Some(1.00),
            daily_workspace_cap_usd: Some(5.00),
        });

        let step1 = TokenUsage {
            prompt_tokens: 200_000,
            output_tokens: 0,
            cached_tokens: 0,
            total_tokens: 200_000,
        };
        // claude-sonnet 200k input = $0.60 -> triggers SoftWarn (>= 0.50, < 1.00)
        let out1 = ledger.record_usage("@demo", "sess-1", "claude-sonnet-4-5", &step1);
        assert!(matches!(out1, QuotaCheckOutcome::SoftWarn { .. }));

        // Another $0.60 -> total $1.20 -> triggers HardCapExceeded (>= 1.00)
        let out2 = ledger.record_usage("@demo", "sess-1", "claude-sonnet-4-5", &step1);
        assert!(matches!(out2, QuotaCheckOutcome::HardCapExceeded { .. }));

        // Reload from disk and verify daily workspace persistence
        let reloaded = UsageLedger::new_persistent(temp_dir.clone());
        let summary = reloaded.summary_for_workspace("@demo");
        assert_eq!(summary.workspace_today.request_count, 2);
        assert!((summary.workspace_today.estimated_cost_usd - 1.20).abs() < 1e-6);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
