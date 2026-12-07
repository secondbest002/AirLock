use crate::agy_bridge::{run_agy_print_headless, AgyPrintOptions};
use crate::approval_channel::{resolve_webhook_url, spawn_webhook_notification};
use crate::artifacts::ArtifactKind;
use crate::jobs::{self, JobStatus};
use crate::mcp_server::auth::{authenticate_request, AuthPrincipal, TokenQuery};
use crate::security::{secure_token_eq, validate_command_with_policy};
use crate::state::AppState;
use crate::tauri_compat::Emitter;
use crate::tools::normalize_guardrail_mode;
use crate::workspace::resolve_workspace;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, TimeZone, Timelike};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{watch, RwLock, Semaphore};

const MAX_RETAINED_RUNS: usize = 200;
const QUOTA_COOLDOWN_SECS: u64 = 15 * 60;
const MAX_WEBHOOK_BODY_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: [bool; 60],
    hours: [bool; 24],
    dom: [bool; 32],
    months: [bool; 13],
    dow: [bool; 7],
    dom_wildcard: bool,
    dow_wildcard: bool,
}

fn parse_cron_field(
    raw: &str,
    min_val: usize,
    max_val: usize,
    target: &mut [bool],
    wrap_seven_to_zero: bool,
) -> Result<bool, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Field cron kosong.".to_string());
    }
    let is_wildcard = trimmed == "*";
    for part in trimmed.split(',') {
        let p = part.trim();
        if p.is_empty() {
            return Err(format!("Ekspresi cron tidak valid: '{raw}'"));
        }
        let (range_part, step) = if let Some((lhs, rhs)) = p.split_once('/') {
            let st = rhs
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("Step cron tidak valid: '{p}'"))?;
            if st == 0 {
                return Err(format!("Step cron harus > 0 pada '{p}'"));
            }
            (lhs.trim(), st)
        } else {
            (p, 1usize)
        };

        let (start, end) = if range_part == "*" {
            (min_val, max_val)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let sa = a
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("Batas awal cron tidak valid: '{p}'"))?;
            let sb = b
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("Batas akhir cron tidak valid: '{p}'"))?;
            if sa > sb || sa < min_val || sb > max_val {
                return Err(format!(
                    "Rentang cron '{p}' di luar batas {min_val}..={max_val}."
                ));
            }
            (sa, sb)
        } else {
            let val = range_part
                .parse::<usize>()
                .map_err(|_| format!("Angka cron tidak valid: '{p}'"))?;
            if val < min_val || val > max_val {
                return Err(format!(
                    "Nilai cron '{val}' di luar batas {min_val}..={max_val}."
                ));
            }
            (val, val)
        };

        let mut v = start;
        while v <= end {
            let idx = if wrap_seven_to_zero && v == 7 { 0 } else { v };
            if idx < target.len() {
                target[idx] = true;
            }
            v = match v.checked_add(step) {
                Some(next) => next,
                None => break,
            };
        }
    }
    Ok(is_wildcard)
}

impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "Ekspresi cron harus memiliki 5 field (menit jam tanggal bulan hari), ditemukan {}.",
                fields.len()
            ));
        }
        let mut minutes = [false; 60];
        let mut hours = [false; 24];
        let mut dom = [false; 32];
        let mut months = [false; 13];
        let mut dow = [false; 7];

        parse_cron_field(fields[0], 0, 59, &mut minutes, false)?;
        parse_cron_field(fields[1], 0, 23, &mut hours, false)?;
        let dom_wildcard = parse_cron_field(fields[2], 1, 31, &mut dom, false)?;
        parse_cron_field(fields[3], 1, 12, &mut months, false)?;
        let dow_wildcard = parse_cron_field(fields[4], 0, 7, &mut dow, true)?;

        Ok(Self {
            minutes,
            hours,
            dom,
            months,
            dow,
            dom_wildcard,
            dow_wildcard,
        })
    }

    fn matches(&self, dt: &DateTime<Local>) -> bool {
        let m = dt.minute() as usize;
        let h = dt.hour() as usize;
        let d = dt.day() as usize;
        let mon = dt.month() as usize;
        let wd = dt.weekday().num_days_from_sunday() as usize;

        if !self.minutes[m] || !self.hours[h] || !self.months[mon] {
            return false;
        }
        let dom_ok = self.dom[d];
        let dow_ok = self.dow[wd];
        if self.dom_wildcard && self.dow_wildcard {
            true
        } else if self.dom_wildcard {
            dow_ok
        } else if self.dow_wildcard {
            dom_ok
        } else {
            dom_ok || dow_ok
        }
    }

    pub fn next_after(&self, after: DateTime<Local>) -> Option<DateTime<Local>> {
        let base_naive = after.naive_local();
        let truncated = base_naive
            .with_second(0)
            .and_then(|t| t.with_nanosecond(0))?;
        let mut cur_naive = truncated + ChronoDuration::minutes(1);
        let max_steps = 366usize * 24 * 60;
        let mut steps = 0usize;

        while steps < max_steps {
            let Some(dt) = Local.from_local_datetime(&cur_naive).earliest() else {
                cur_naive += ChronoDuration::minutes(1);
                steps += 1;
                continue;
            };
            let mon = dt.month() as usize;
            if !self.months[mon] {
                let next_day = (cur_naive.date() + ChronoDuration::days(1))
                    .and_hms_opt(0, 0, 0)?;
                let diff = (next_day - cur_naive).num_minutes().max(1) as usize;
                cur_naive = next_day;
                steps += diff;
                continue;
            }
            let d = dt.day() as usize;
            let wd = dt.weekday().num_days_from_sunday() as usize;
            let day_ok = if self.dom_wildcard && self.dow_wildcard {
                true
            } else if self.dom_wildcard {
                self.dow[wd]
            } else if self.dow_wildcard {
                self.dom[d]
            } else {
                self.dom[d] || self.dow[wd]
            };
            if !day_ok {
                let next_day = (cur_naive.date() + ChronoDuration::days(1))
                    .and_hms_opt(0, 0, 0)?;
                let diff = (next_day - cur_naive).num_minutes().max(1) as usize;
                cur_naive = next_day;
                steps += diff;
                continue;
            }
            let h = dt.hour() as usize;
            if !self.hours[h] {
                cur_naive += ChronoDuration::minutes(60 - dt.minute() as i64);
                steps += 60 - dt.minute() as usize;
                continue;
            }
            if self.matches(&dt) {
                return Some(dt);
            }
            cur_naive += ChronoDuration::minutes(1);
            steps += 1;
        }
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub workspace_alias: String,
    pub trigger_kind: String,
    pub interval_mins: u64,
    pub cron_expr: String,
    pub webhook_secret: String,
    pub action_kind: String,
    pub shell_command: String,
    pub preflight_trigger: String,
    pub mcp_tool_name: String,
    pub mcp_tool_args_json: String,
    pub prompt: String,
    pub model_override: String,
    pub effort_override: String,
    pub guardrail_override: Option<String>,
    pub use_worktree: bool,
    pub agy_sandbox: bool,
    pub timeout_secs: u64,
    pub overlap_policy: String,
    pub catch_up_policy: String,
    pub notify_webhook_url: String,
    pub save_artifact: bool,
    pub paused_reason: Option<String>,
    pub next_run_epoch: Option<i64>,
    pub last_run_at: Option<String>,
    pub last_status: Option<String>,
    pub is_running: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AutomationInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub workspace_alias: String,
    pub trigger_kind: String,
    #[serde(default = "default_interval_mins")]
    pub interval_mins: u64,
    #[serde(default)]
    pub cron_expr: String,
    #[serde(default)]
    pub webhook_secret: String,
    pub action_kind: String,
    #[serde(default)]
    pub shell_command: String,
    #[serde(default = "default_preflight_trigger")]
    pub preflight_trigger: String,
    #[serde(default)]
    pub mcp_tool_name: String,
    #[serde(default = "default_json_obj")]
    pub mcp_tool_args_json: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub model_override: String,
    #[serde(default)]
    pub effort_override: String,
    #[serde(default)]
    pub guardrail_override: Option<String>,
    #[serde(default)]
    pub use_worktree: bool,
    #[serde(default = "default_true")]
    pub agy_sandbox: bool,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default = "default_overlap_policy")]
    pub overlap_policy: String,
    #[serde(default = "default_catch_up_policy")]
    pub catch_up_policy: String,
    #[serde(default)]
    pub notify_webhook_url: String,
    #[serde(default = "default_true")]
    pub save_artifact: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomationRunRecord {
    pub id: String,
    pub automation_id: String,
    pub automation_name: String,
    pub trigger_source: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: i64,
    pub exit_code: Option<i32>,
    pub summary: String,
    pub output_text: String,
    pub worktree_branch: Option<String>,
    pub artifact_id: Option<String>,
    pub error_text: Option<String>,
}

fn default_true() -> bool {
    true
}
fn default_interval_mins() -> u64 {
    60
}
fn default_preflight_trigger() -> String {
    "on_nonzero".to_string()
}
fn default_json_obj() -> String {
    "{}".to_string()
}
fn default_timeout_secs() -> u64 {
    300
}
fn default_overlap_policy() -> String {
    "skip_if_running".to_string()
}
fn default_catch_up_policy() -> String {
    "skip_missed".to_string()
}

pub struct AutomationManager {
    conn: Mutex<Connection>,
    active_runs: RwLock<HashMap<String, (String, watch::Sender<bool>)>>,
    agy_semaphore: Arc<Semaphore>,
    quota_cooldown_until: RwLock<Option<Instant>>,
}

impl AutomationManager {
    pub fn new_persistent(data_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&data_dir);
        let db_path = data_dir.join("automations.db");
        let conn = Connection::open(&db_path).unwrap_or_else(|_| {
            Connection::open_in_memory().expect("fallback in-memory sqlite for automations")
        });
        let mgr = Self {
            conn: Mutex::new(conn),
            active_runs: RwLock::new(HashMap::new()),
            agy_semaphore: Arc::new(Semaphore::new(2)),
            quota_cooldown_until: RwLock::new(None),
        };
        mgr.init_schema();
        mgr
    }

    pub fn new_in_memory() -> Self {
        let conn = Connection::open_in_memory().expect("in-memory sqlite for automations");
        let mgr = Self {
            conn: Mutex::new(conn),
            active_runs: RwLock::new(HashMap::new()),
            agy_semaphore: Arc::new(Semaphore::new(2)),
            quota_cooldown_until: RwLock::new(None),
        };
        mgr.init_schema();
        mgr
    }

    fn lock_conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn init_schema(&self) {
        let conn = self.lock_conn();
        let _ = conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS automations (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL,
                 description TEXT NOT NULL DEFAULT '',
                 enabled INTEGER NOT NULL DEFAULT 1,
                 workspace_alias TEXT NOT NULL DEFAULT '',
                 trigger_kind TEXT NOT NULL,
                 interval_mins INTEGER NOT NULL DEFAULT 60,
                 cron_expr TEXT NOT NULL DEFAULT '',
                 webhook_secret TEXT NOT NULL DEFAULT '',
                 action_kind TEXT NOT NULL,
                 shell_command TEXT NOT NULL DEFAULT '',
                 preflight_trigger TEXT NOT NULL DEFAULT 'on_nonzero',
                 mcp_tool_name TEXT NOT NULL DEFAULT '',
                 mcp_tool_args_json TEXT NOT NULL DEFAULT '{}',
                 prompt TEXT NOT NULL DEFAULT '',
                 model_override TEXT NOT NULL DEFAULT '',
                 effort_override TEXT NOT NULL DEFAULT '',
                 guardrail_override TEXT,
                 use_worktree INTEGER NOT NULL DEFAULT 0,
                 agy_sandbox INTEGER NOT NULL DEFAULT 1,
                 timeout_secs INTEGER NOT NULL DEFAULT 300,
                 overlap_policy TEXT NOT NULL DEFAULT 'skip_if_running',
                 catch_up_policy TEXT NOT NULL DEFAULT 'skip_missed',
                 notify_webhook_url TEXT NOT NULL DEFAULT '',
                 save_artifact INTEGER NOT NULL DEFAULT 1,
                 paused_reason TEXT,
                 next_run_epoch INTEGER,
                 last_run_at TEXT,
                 last_status TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS automation_runs (
                 id TEXT PRIMARY KEY,
                 automation_id TEXT NOT NULL,
                 automation_name TEXT NOT NULL,
                 trigger_source TEXT NOT NULL,
                 status TEXT NOT NULL,
                 started_at TEXT NOT NULL,
                 finished_at TEXT,
                 duration_ms INTEGER NOT NULL DEFAULT 0,
                 exit_code INTEGER,
                 summary TEXT NOT NULL DEFAULT '',
                 output_text TEXT NOT NULL DEFAULT '',
                 worktree_branch TEXT,
                 artifact_id TEXT,
                 error_text TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_auto_runs_started ON automation_runs(started_at DESC);",
        );
    }

    pub fn active_enabled_count(&self) -> usize {
        let conn = self.lock_conn();
        conn.query_row(
            "SELECT COUNT(*) FROM automations WHERE enabled = 1 AND paused_reason IS NULL",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    fn compute_next_run_epoch(
        enabled: bool,
        trigger_kind: &str,
        interval_mins: u64,
        cron_expr: &str,
        now: DateTime<Local>,
    ) -> Result<Option<i64>, String> {
        if !enabled {
            return Ok(None);
        }
        match trigger_kind {
            "interval" => {
                let mins = interval_mins.max(1) as i64;
                Ok(Some((now + ChronoDuration::minutes(mins)).timestamp()))
            }
            "cron" => {
                let sched = CronSchedule::parse(cron_expr)?;
                let next = sched
                    .next_after(now)
                    .ok_or_else(|| format!("Tidak ada jadwal berikutnya untuk cron '{cron_expr}'."))?;
                Ok(Some(next.timestamp()))
            }
            "manual" | "webhook" => Ok(None),
            other => Err(format!("Trigger kind tidak valid: '{other}'.")),
        }
    }

    fn validate_and_normalize_input(input: AutomationInput) -> Result<AutomationInput, String> {
        let mut out = input;
        out.name = out.name.trim().to_string();
        if out.name.is_empty() {
            return Err("Nama automation wajib diisi.".to_string());
        }
        out.description = out.description.trim().to_string();
        out.workspace_alias = out.workspace_alias.trim().trim_start_matches('@').to_string();
        out.trigger_kind = out.trigger_kind.trim().to_ascii_lowercase();
        if !matches!(
            out.trigger_kind.as_str(),
            "cron" | "interval" | "manual" | "webhook"
        ) {
            return Err(format!("Trigger kind tidak valid: '{}'.", out.trigger_kind));
        }
        out.interval_mins = out.interval_mins.max(1);
        out.cron_expr = out.cron_expr.trim().to_string();
        if out.trigger_kind == "cron" {
            CronSchedule::parse(&out.cron_expr)?;
        }
        out.webhook_secret = out.webhook_secret.trim().to_string();
        if out.trigger_kind == "webhook" && out.webhook_secret.is_empty() {
            out.webhook_secret = AppState::generate_token();
        }

        out.action_kind = out.action_kind.trim().to_ascii_lowercase();
        if !matches!(
            out.action_kind.as_str(),
            "shell" | "mcp_tool" | "agent_agy" | "preflight_then_agent" | "agent_local"
        ) {
            return Err(format!("Action kind tidak valid: '{}'.", out.action_kind));
        }
        out.shell_command = out.shell_command.trim().to_string();
        out.mcp_tool_name = out.mcp_tool_name.trim().to_string();
        out.mcp_tool_args_json = if out.mcp_tool_args_json.trim().is_empty() {
            "{}".to_string()
        } else {
            out.mcp_tool_args_json.trim().to_string()
        };
        out.prompt = out.prompt.trim().to_string();
        out.preflight_trigger = match out.preflight_trigger.trim().to_ascii_lowercase().as_str() {
            "on_output" | "always" => out.preflight_trigger.trim().to_ascii_lowercase(),
            _ => "on_nonzero".to_string(),
        };

        match out.action_kind.as_str() {
            "shell" => {
                if out.shell_command.is_empty() {
                    return Err("Command shell wajib diisi untuk action 'shell'.".to_string());
                }
            }
            "mcp_tool" => {
                if out.mcp_tool_name.is_empty() {
                    return Err("Nama MCP tool wajib diisi untuk action 'mcp_tool'.".to_string());
                }
                let parsed: Value = serde_json::from_str(&out.mcp_tool_args_json)
                    .map_err(|e| format!("Argumen JSON MCP tool tidak valid: {e}"))?;
                if !parsed.is_object() {
                    return Err("Argumen JSON MCP tool harus berupa object `{...}`.".to_string());
                }
            }
            "agent_agy" | "agent_local" => {
                if out.prompt.is_empty() {
                    return Err("Prompt wajib diisi untuk action agent.".to_string());
                }
            }
            "preflight_then_agent" => {
                if out.shell_command.is_empty() || out.prompt.is_empty() {
                    return Err(
                        "Shell preflight command dan prompt wajib diisi untuk 'preflight_then_agent'."
                            .to_string(),
                    );
                }
            }
            _ => {}
        }

        out.model_override = out.model_override.trim().to_string();
        out.effort_override = out.effort_override.trim().to_ascii_lowercase();
        if !matches!(
            out.effort_override.as_str(),
            "" | "low" | "medium" | "high" | "xhigh" | "max"
        ) {
            return Err(format!("Effort override tidak valid: '{}'.", out.effort_override));
        }
        out.guardrail_override = out
            .guardrail_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| normalize_guardrail_mode(s).to_string());
        out.timeout_secs = out.timeout_secs.clamp(10, 1800);
        out.overlap_policy = if out.overlap_policy.trim().eq_ignore_ascii_case("allow_parallel") {
            "allow_parallel".to_string()
        } else {
            "skip_if_running".to_string()
        };
        out.catch_up_policy = if out.catch_up_policy.trim().eq_ignore_ascii_case("run_once_on_wake") {
            "run_once_on_wake".to_string()
        } else {
            "skip_missed".to_string()
        };
        out.notify_webhook_url = out.notify_webhook_url.trim().to_string();
        if !out.notify_webhook_url.is_empty()
            && !out.notify_webhook_url.eq_ignore_ascii_case("default")
            && !out.notify_webhook_url.starts_with("http://")
            && !out.notify_webhook_url.starts_with("https://")
        {
            return Err(
                "Notify webhook URL harus kosong, 'default', atau diawali http:// / https://."
                    .to_string(),
            );
        }

        Ok(out)
    }

    fn row_to_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<AutomationSummary> {
        Ok(AutomationSummary {
            id: row.get(0)?,
            name: row.get(1)?,
            description: row.get(2)?,
            enabled: row.get::<_, i64>(3)? != 0,
            workspace_alias: row.get(4)?,
            trigger_kind: row.get(5)?,
            interval_mins: row.get::<_, i64>(6)?.max(1) as u64,
            cron_expr: row.get(7)?,
            webhook_secret: row.get(8)?,
            action_kind: row.get(9)?,
            shell_command: row.get(10)?,
            preflight_trigger: row.get(11)?,
            mcp_tool_name: row.get(12)?,
            mcp_tool_args_json: row.get(13)?,
            prompt: row.get(14)?,
            model_override: row.get(15)?,
            effort_override: row.get(16)?,
            guardrail_override: row.get(17)?,
            use_worktree: row.get::<_, i64>(18)? != 0,
            agy_sandbox: row.get::<_, i64>(19)? != 0,
            timeout_secs: row.get::<_, i64>(20)?.max(10) as u64,
            overlap_policy: row.get(21)?,
            catch_up_policy: row.get(22)?,
            notify_webhook_url: row.get(23)?,
            save_artifact: row.get::<_, i64>(24)? != 0,
            paused_reason: row.get(25)?,
            next_run_epoch: row.get(26)?,
            last_run_at: row.get(27)?,
            last_status: row.get(28)?,
            is_running: false,
            created_at: row.get(29)?,
            updated_at: row.get(30)?,
        })
    }

    const SELECT_AUTOMATIONS_SQL: &'static str = "SELECT id, name, description, enabled, workspace_alias, trigger_kind, interval_mins, cron_expr, webhook_secret, action_kind, shell_command, preflight_trigger, mcp_tool_name, mcp_tool_args_json, prompt, model_override, effort_override, guardrail_override, use_worktree, agy_sandbox, timeout_secs, overlap_policy, catch_up_policy, notify_webhook_url, save_artifact, paused_reason, next_run_epoch, last_run_at, last_status, created_at, updated_at FROM automations";

    pub async fn list_automations(&self) -> Vec<AutomationSummary> {
        let running_ids: std::collections::HashSet<String> = {
            let guard = self.active_runs.read().await;
            guard.values().map(|(aid, _)| aid.clone()).collect()
        };
        let conn = self.lock_conn();
        let sql = format!("{} ORDER BY created_at DESC", Self::SELECT_AUTOMATIONS_SQL);
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return Vec::new();
        };
        let rows = stmt
            .query_map([], Self::row_to_summary)
            .ok()
            .map(|iter| {
                iter.filter_map(Result::ok)
                    .map(|mut item| {
                        item.is_running = running_ids.contains(&item.id);
                        item
                    })
                    .collect()
            })
            .unwrap_or_default();
        rows
    }

    pub async fn get_automation(&self, id: &str) -> Option<AutomationSummary> {
        let running_ids: std::collections::HashSet<String> = {
            let guard = self.active_runs.read().await;
            guard.values().map(|(aid, _)| aid.clone()).collect()
        };
        let conn = self.lock_conn();
        let sql = format!("{} WHERE id = ?1", Self::SELECT_AUTOMATIONS_SQL);
        let mut item = conn
            .query_row(&sql, params![id.trim()], Self::row_to_summary)
            .optional()
            .ok()
            .flatten()?;
        item.is_running = running_ids.contains(&item.id);
        Some(item)
    }

    pub async fn upsert_automation(&self, input: AutomationInput) -> Result<AutomationSummary, String> {
        let clean = Self::validate_and_normalize_input(input)?;
        let now_str = AppState::now_timestamp();
        let now_dt = Local::now();
        let next_epoch = Self::compute_next_run_epoch(
            clean.enabled,
            &clean.trigger_kind,
            clean.interval_mins,
            &clean.cron_expr,
            now_dt,
        )?;

        let id = clean
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("auto_{}", &AppState::generate_token()[..10]));

        {
            let conn = self.lock_conn();
            let exists: bool = conn
                .query_row(
                    "SELECT 1 FROM automations WHERE id = ?1",
                    params![&id],
                    |_| Ok(true),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or(false);

            if exists {
                conn.execute(
                    "UPDATE automations SET name=?2, description=?3, enabled=?4, workspace_alias=?5, trigger_kind=?6, interval_mins=?7, cron_expr=?8, webhook_secret=?9, action_kind=?10, shell_command=?11, preflight_trigger=?12, mcp_tool_name=?13, mcp_tool_args_json=?14, prompt=?15, model_override=?16, effort_override=?17, guardrail_override=?18, use_worktree=?19, agy_sandbox=?20, timeout_secs=?21, overlap_policy=?22, catch_up_policy=?23, notify_webhook_url=?24, save_artifact=?25, paused_reason=NULL, next_run_epoch=?26, updated_at=?27 WHERE id=?1",
                    params![
                        &id,
                        &clean.name,
                        &clean.description,
                        if clean.enabled { 1i64 } else { 0i64 },
                        &clean.workspace_alias,
                        &clean.trigger_kind,
                        clean.interval_mins as i64,
                        &clean.cron_expr,
                        &clean.webhook_secret,
                        &clean.action_kind,
                        &clean.shell_command,
                        &clean.preflight_trigger,
                        &clean.mcp_tool_name,
                        &clean.mcp_tool_args_json,
                        &clean.prompt,
                        &clean.model_override,
                        &clean.effort_override,
                        &clean.guardrail_override,
                        if clean.use_worktree { 1i64 } else { 0i64 },
                        if clean.agy_sandbox { 1i64 } else { 0i64 },
                        clean.timeout_secs as i64,
                        &clean.overlap_policy,
                        &clean.catch_up_policy,
                        &clean.notify_webhook_url,
                        if clean.save_artifact { 1i64 } else { 0i64 },
                        next_epoch,
                        &now_str,
                    ],
                )
                .map_err(|e| format!("Gagal memperbarui automation: {e}"))?;
            } else {
                conn.execute(
                    "INSERT INTO automations (id, name, description, enabled, workspace_alias, trigger_kind, interval_mins, cron_expr, webhook_secret, action_kind, shell_command, preflight_trigger, mcp_tool_name, mcp_tool_args_json, prompt, model_override, effort_override, guardrail_override, use_worktree, agy_sandbox, timeout_secs, overlap_policy, catch_up_policy, notify_webhook_url, save_artifact, paused_reason, next_run_epoch, last_run_at, last_status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, NULL, ?26, NULL, NULL, ?27, ?27)",
                    params![
                        &id,
                        &clean.name,
                        &clean.description,
                        if clean.enabled { 1i64 } else { 0i64 },
                        &clean.workspace_alias,
                        &clean.trigger_kind,
                        clean.interval_mins as i64,
                        &clean.cron_expr,
                        &clean.webhook_secret,
                        &clean.action_kind,
                        &clean.shell_command,
                        &clean.preflight_trigger,
                        &clean.mcp_tool_name,
                        &clean.mcp_tool_args_json,
                        &clean.prompt,
                        &clean.model_override,
                        &clean.effort_override,
                        &clean.guardrail_override,
                        if clean.use_worktree { 1i64 } else { 0i64 },
                        if clean.agy_sandbox { 1i64 } else { 0i64 },
                        clean.timeout_secs as i64,
                        &clean.overlap_policy,
                        &clean.catch_up_policy,
                        &clean.notify_webhook_url,
                        if clean.save_artifact { 1i64 } else { 0i64 },
                        next_epoch,
                        &now_str,
                    ],
                )
                .map_err(|e| format!("Gagal menyimpan automation baru: {e}"))?;
            }
        }

        self.get_automation(&id)
            .await
            .ok_or_else(|| "Automation tersimpan namun gagal dimuat kembali.".to_string())
    }

    pub async fn toggle_automation(&self, id: &str, enabled: bool) -> Result<AutomationSummary, String> {
        let existing = self
            .get_automation(id)
            .await
            .ok_or_else(|| format!("Automation '{id}' tidak ditemukan."))?;
        let next_epoch = Self::compute_next_run_epoch(
            enabled,
            &existing.trigger_kind,
            existing.interval_mins,
            &existing.cron_expr,
            Local::now(),
        )?;
        let now_str = AppState::now_timestamp();
        {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE automations SET enabled=?2, paused_reason=CASE WHEN ?2=1 THEN NULL ELSE paused_reason END, next_run_epoch=?3, updated_at=?4 WHERE id=?1",
                params![id.trim(), if enabled { 1i64 } else { 0i64 }, next_epoch, &now_str],
            )
            .map_err(|e| format!("Gagal mengubah status automation: {e}"))?;
        }
        self.get_automation(id)
            .await
            .ok_or_else(|| format!("Automation '{id}' tidak ditemukan."))
    }

    pub async fn clear_pause(&self, id: &str) -> Result<AutomationSummary, String> {
        let existing = self
            .get_automation(id)
            .await
            .ok_or_else(|| format!("Automation '{id}' tidak ditemukan."))?;
        let next_epoch = Self::compute_next_run_epoch(
            existing.enabled,
            &existing.trigger_kind,
            existing.interval_mins,
            &existing.cron_expr,
            Local::now(),
        )?;
        let now_str = AppState::now_timestamp();
        {
            let conn = self.lock_conn();
            conn.execute(
                "UPDATE automations SET paused_reason=NULL, next_run_epoch=?2, updated_at=?3 WHERE id=?1",
                params![id.trim(), next_epoch, &now_str],
            )
            .map_err(|e| format!("Gagal mereset pause automation: {e}"))?;
        }
        *self.quota_cooldown_until.write().await = None;
        self.get_automation(id)
            .await
            .ok_or_else(|| format!("Automation '{id}' tidak ditemukan."))
    }

    pub fn delete_automation(&self, id: &str) -> Result<(), String> {
        let conn = self.lock_conn();
        conn.execute("DELETE FROM automations WHERE id = ?1", params![id.trim()])
            .map_err(|e| format!("Gagal menghapus automation: {e}"))?;
        Ok(())
    }

    pub fn list_runs(&self, automation_id: Option<&str>, limit: usize) -> Vec<AutomationRunRecord> {
        let eff_limit = limit.clamp(1, 200) as i64;
        let conn = self.lock_conn();
        let (sql, filter_id) = match automation_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(aid) => (
                "SELECT id, automation_id, automation_name, trigger_source, status, started_at, finished_at, duration_ms, exit_code, summary, output_text, worktree_branch, artifact_id, error_text FROM automation_runs WHERE automation_id = ?1 ORDER BY started_at DESC LIMIT ?2",
                Some(aid.to_string()),
            ),
            None => (
                "SELECT id, automation_id, automation_name, trigger_source, status, started_at, finished_at, duration_ms, exit_code, summary, output_text, worktree_branch, artifact_id, error_text FROM automation_runs ORDER BY started_at DESC LIMIT ?1",
                None,
            ),
        };
        let Ok(mut stmt) = conn.prepare(sql) else {
            return Vec::new();
        };
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<AutomationRunRecord> {
            Ok(AutomationRunRecord {
                id: row.get(0)?,
                automation_id: row.get(1)?,
                automation_name: row.get(2)?,
                trigger_source: row.get(3)?,
                status: row.get(4)?,
                started_at: row.get(5)?,
                finished_at: row.get(6)?,
                duration_ms: row.get(7)?,
                exit_code: row.get(8)?,
                summary: row.get(9)?,
                output_text: row.get(10)?,
                worktree_branch: row.get(11)?,
                artifact_id: row.get(12)?,
                error_text: row.get(13)?,
            })
        };
        if let Some(aid) = filter_id {
            stmt.query_map(params![aid, eff_limit], map_row)
                .ok()
                .map(|it| it.filter_map(Result::ok).collect())
                .unwrap_or_default()
        } else {
            stmt.query_map(params![eff_limit], map_row)
                .ok()
                .map(|it| it.filter_map(Result::ok).collect())
                .unwrap_or_default()
        }
    }

    pub fn recover_on_startup(&self) {
        let now_dt = Local::now();
        let now_epoch = now_dt.timestamp();
        let now_str = AppState::now_timestamp();
        let mut updates: Vec<(String, Option<i64>)> = Vec::new();

        {
            let conn = self.lock_conn();
            let _ = conn.execute(
                "UPDATE automation_runs SET status='failed', finished_at=?1, error_text='Interrupted by restart' WHERE status='running'",
                params![&now_str],
            );
            let sql = format!(
                "{} WHERE enabled = 1 AND trigger_kind IN ('cron', 'interval')",
                Self::SELECT_AUTOMATIONS_SQL
            );
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map([], Self::row_to_summary) {
                    for item in rows.flatten() {
                        if let Some(next_ep) = item.next_run_epoch {
                            if next_ep < now_epoch && item.catch_up_policy == "skip_missed" {
                                if let Ok(new_next) = Self::compute_next_run_epoch(
                                    true,
                                    &item.trigger_kind,
                                    item.interval_mins,
                                    &item.cron_expr,
                                    now_dt,
                                ) {
                                    updates.push((item.id, new_next));
                                }
                            }
                        } else if let Ok(new_next) = Self::compute_next_run_epoch(
                            true,
                            &item.trigger_kind,
                            item.interval_mins,
                            &item.cron_expr,
                            now_dt,
                        ) {
                            updates.push((item.id, new_next));
                        }
                    }
                }
            }
            for (id, next_ep) in updates {
                let _ = conn.execute(
                    "UPDATE automations SET next_run_epoch=?2, updated_at=?3 WHERE id=?1",
                    params![id, next_ep, &now_str],
                );
            }
        }
    }

    fn claim_due_automations(&self) -> Vec<AutomationSummary> {
        let now_dt = Local::now();
        let now_epoch = now_dt.timestamp();
        let now_str = AppState::now_timestamp();
        let mut due = Vec::new();

        let conn = self.lock_conn();
        let sql = format!(
            "{} WHERE enabled = 1 AND paused_reason IS NULL AND trigger_kind IN ('cron', 'interval') AND next_run_epoch IS NOT NULL AND next_run_epoch <= ?1",
            Self::SELECT_AUTOMATIONS_SQL
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map(params![now_epoch], Self::row_to_summary) {
                for item in rows.flatten() {
                    let next_ep = Self::compute_next_run_epoch(
                        true,
                        &item.trigger_kind,
                        item.interval_mins,
                        &item.cron_expr,
                        now_dt,
                    )
                    .ok()
                    .flatten();
                    let _ = conn.execute(
                        "UPDATE automations SET next_run_epoch=?2, updated_at=?3 WHERE id=?1",
                        params![&item.id, next_ep, &now_str],
                    );
                    due.push(item);
                }
            }
        }
        due
    }

    fn insert_run_start(&self, rec: &AutomationRunRecord) {
        let conn = self.lock_conn();
        let _ = conn.execute(
            "INSERT INTO automation_runs (id, automation_id, automation_name, trigger_source, status, started_at, finished_at, duration_ms, exit_code, summary, output_text, worktree_branch, artifact_id, error_text) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, 0, NULL, ?7, '', ?8, NULL, NULL)",
            params![
                &rec.id,
                &rec.automation_id,
                &rec.automation_name,
                &rec.trigger_source,
                &rec.status,
                &rec.started_at,
                &rec.summary,
                &rec.worktree_branch,
            ],
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_run_record(
        &self,
        run_id: &str,
        automation_id: &str,
        status: &str,
        duration_ms: i64,
        exit_code: Option<i32>,
        summary: &str,
        output_text: &str,
        worktree_branch: Option<&str>,
        artifact_id: Option<&str>,
        error_text: Option<&str>,
        paused_reason: Option<&str>,
    ) {
        let now_str = AppState::now_timestamp();
        let clipped_output: String = output_text.chars().take(16_000).collect();
        let conn = self.lock_conn();
        let _ = conn.execute(
            "UPDATE automation_runs SET status=?2, finished_at=?3, duration_ms=?4, exit_code=?5, summary=?6, output_text=?7, worktree_branch=?8, artifact_id=?9, error_text=?10 WHERE id=?1",
            params![
                run_id,
                status,
                &now_str,
                duration_ms.max(0),
                exit_code,
                summary,
                &clipped_output,
                worktree_branch,
                artifact_id,
                error_text,
            ],
        );
        let _ = conn.execute(
            "UPDATE automations SET last_run_at=?2, last_status=?3, paused_reason=COALESCE(?4, paused_reason), updated_at=?2 WHERE id=?1",
            params![automation_id, &now_str, status, paused_reason],
        );
        let _ = conn.execute(
            "DELETE FROM automation_runs WHERE id NOT IN (SELECT id FROM automation_runs ORDER BY started_at DESC LIMIT ?1)",
            params![MAX_RETAINED_RUNS as i64],
        );
    }

    pub async fn is_automation_running(&self, automation_id: &str) -> bool {
        let guard = self.active_runs.read().await;
        guard.values().any(|(aid, _)| aid == automation_id)
    }

    pub async fn cancel_run(&self, run_id: &str) -> bool {
        let guard = self.active_runs.read().await;
        if let Some((_, tx)) = guard.get(run_id.trim()) {
            let _ = tx.send(true);
            true
        } else {
            false
        }
    }

    pub async fn cancel_all_runs(&self) {
        let txs: Vec<watch::Sender<bool>> = {
            let guard = self.active_runs.read().await;
            guard.values().map(|(_, tx)| tx.clone()).collect()
        };
        for tx in txs {
            let _ = tx.send(true);
        }
    }
}

pub fn evaluate_preflight_escalation(
    preflight_trigger: &str,
    exit_code: i32,
    output: &str,
) -> bool {
    match preflight_trigger {
        "always" => true,
        "on_output" => exit_code != 0 || !output.trim().is_empty(),
        _ => exit_code != 0,
    }
}

pub fn spawn_automation_scheduler(state: Arc<AppState>) {
    state.automations.recover_on_startup();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let due = state.automations.claim_due_automations();
            for auto in due {
                let _ = trigger_automation_execution(
                    state.clone(),
                    auto,
                    "schedule".to_string(),
                    None,
                )
                .await;
            }
        }
    });
}

pub async fn run_automation_now(state: Arc<AppState>, id: &str) -> Result<String, String> {
    let auto = state
        .automations
        .get_automation(id)
        .await
        .ok_or_else(|| format!("Automation '{id}' tidak ditemukan."))?;
    trigger_automation_execution(state, auto, "manual".to_string(), None).await
}

pub async fn trigger_automation_execution(
    state: Arc<AppState>,
    auto: AutomationSummary,
    trigger_source: String,
    webhook_payload: Option<String>,
) -> Result<String, String> {
    if auto.overlap_policy == "skip_if_running"
        && state.automations.is_automation_running(&auto.id).await
    {
        return Err(format!(
            "Automation '{}' sedang berjalan (overlap policy: skip_if_running).",
            auto.name
        ));
    }

    let run_id = format!("arun_{}", &AppState::generate_token()[..10]);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    {
        state
            .automations
            .active_runs
            .write()
            .await
            .insert(run_id.clone(), (auto.id.clone(), cancel_tx));
    }

    let initial_rec = AutomationRunRecord {
        id: run_id.clone(),
        automation_id: auto.id.clone(),
        automation_name: auto.name.clone(),
        trigger_source: trigger_source.clone(),
        status: "running".to_string(),
        started_at: AppState::now_timestamp(),
        finished_at: None,
        duration_ms: 0,
        exit_code: None,
        summary: "Running...".to_string(),
        output_text: String::new(),
        worktree_branch: None,
        artifact_id: None,
        error_text: None,
    };
    state.automations.insert_run_start(&initial_rec);
    emit_automation_updated(&state).await;

    let state_bg = Arc::clone(&state);
    let run_id_bg = run_id.clone();
    tokio::spawn(async move {
        execute_automation_run(
            state_bg,
            auto,
            run_id_bg,
            trigger_source,
            webhook_payload,
            cancel_rx,
        )
        .await;
    });

    Ok(run_id)
}

async fn run_shell_via_jobs(
    state: &AppState,
    cwd: &Path,
    ws_alias: &str,
    command: &str,
    label: &str,
    timeout_secs: u64,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<(i32, String, bool), String> {
    let (cmd_policy, cmd_allowlist) = state.command_policy_and_allowlist().await;
    validate_command_with_policy(command, &cmd_policy, &cmd_allowlist)?;
    let (summary, mut done_rx) = jobs::start_job_for_source(
        state,
        cwd,
        command,
        Some(label.to_string()),
        timeout_secs,
        Some(ws_alias.to_string()),
        Some("Automation".to_string()),
    )
    .await?;

    let mut cancelled = false;
    while !*done_rx.borrow_and_update() {
        tokio::select! {
            _ = async { let _ = cancel_rx.wait_for(|&c| c).await; } => {
                cancelled = true;
                break;
            }
            res = done_rx.changed() => {
                if res.is_err() {
                    break;
                }
            }
        }
    }
    if cancelled {
        let _ = jobs::stop_job(state, &summary.job_id).await;
    }

    if let Some((status, exit_code, _elapsed, compressed, _total_lines)) =
        jobs::get_job_snapshot_output(state, &summary.job_id, 180).await
    {
        let code = exit_code.unwrap_or(match status {
            JobStatus::Completed => 0,
            _ => -1,
        });
        Ok((code, compressed, cancelled || status == JobStatus::Killed))
    } else {
        Ok((if cancelled { -1 } else { 0 }, String::new(), cancelled))
    }
}

async fn run_agy_action(
    state: &AppState,
    auto: &AutomationSummary,
    cwd: &Path,
    effective_guardrail: &str,
    prompt: &str,
    cancel_rx: watch::Receiver<bool>,
) -> Result<(String, String, Option<i32>, bool, bool), String> {
    if let Some(until) = *state.automations.quota_cooldown_until.read().await {
        if Instant::now() < until {
            let rem = until.saturating_duration_since(Instant::now()).as_secs();
            return Ok((
                "quota_paused".to_string(),
                format!("Antigravity sedang dalam masa cooldown kuota ({rem}s tersisa)."),
                None,
                true,
                false,
            ));
        }
    }

    let _permit = state
        .automations
        .agy_semaphore
        .acquire()
        .await
        .map_err(|_| "Semaphore Antigravity tertutup.".to_string())?;

    let (bin_path, cfg_model, cfg_effort) = {
        let cfg = state.config.read().await;
        (
            cfg.agy_binary_path.clone(),
            cfg.agy_model.clone(),
            cfg.agy_effort.clone(),
        )
    };
    let model = if !auto.model_override.trim().is_empty() {
        auto.model_override.clone()
    } else {
        cfg_model
    };
    let effort = if !auto.effort_override.trim().is_empty() {
        auto.effort_override.clone()
    } else {
        cfg_effort
    };

    let res = run_agy_print_headless(
        AgyPrintOptions {
            binary_path: Some(bin_path),
            cwd: cwd.to_path_buf(),
            prompt: prompt.to_string(),
            model,
            effort,
            guardrail_mode: effective_guardrail.to_string(),
            sandbox: auto.agy_sandbox,
            timeout_secs: auto.timeout_secs,
            json_schema: None,
        },
        cancel_rx,
    )
    .await?;

    if res.cancelled {
        return Ok((
            "cancelled".to_string(),
            res.reply,
            res.exit_code,
            false,
            true,
        ));
    }
    if res.quota_limited {
        *state.automations.quota_cooldown_until.write().await =
            Some(Instant::now() + Duration::from_secs(QUOTA_COOLDOWN_SECS));
        let msg = if res.stderr.is_empty() {
            res.reply
        } else {
            format!("{}\n{}", res.reply, res.stderr)
        };
        return Ok(("quota_paused".to_string(), msg.trim().to_string(), res.exit_code, true, false));
    }

    let status = if res.success { "completed" } else { "failed" };
    let mut output = res.reply;
    if !res.stderr.is_empty() && !res.success {
        if !output.is_empty() {
            output.push_str("\n\n--- STDERR ---\n");
        }
        output.push_str(&res.stderr);
    }
    Ok((status.to_string(), output, res.exit_code, false, false))
}

async fn execute_automation_run(
    state: Arc<AppState>,
    auto: AutomationSummary,
    run_id: String,
    trigger_source: String,
    webhook_payload: Option<String>,
    cancel_rx: watch::Receiver<bool>,
) {
    let started = Instant::now();
    let ws_req = if auto.workspace_alias.trim().is_empty() {
        None
    } else {
        Some(auto.workspace_alias.as_str())
    };
    let ws = match resolve_workspace(&state, ws_req, None).await {
        Ok(w) => w,
        Err(err) => {
            state.automations.active_runs.write().await.remove(&run_id);
            state.automations.finish_run_record(
                &run_id,
                &auto.id,
                "failed",
                started.elapsed().as_millis() as i64,
                None,
                &format!("Workspace error: {err}"),
                "",
                None,
                None,
                Some(&err),
                None,
            );
            emit_automation_updated(&state).await;
            return;
        }
    };

    // Workspace read_only lock always takes precedence over automation override.
    let effective_guardrail = if ws.effective_guardrail == "read_only" {
        "read_only".to_string()
    } else if let Some(ref ov) = auto.guardrail_override {
        normalize_guardrail_mode(ov).to_string()
    } else {
        ws.effective_guardrail.clone()
    };

    let mut worktree_branch: Option<String> = None;
    let mut exec_root: PathBuf = ws.canon_root.clone();
    let uses_agy_agent = matches!(
        auto.action_kind.as_str(),
        "agent_agy" | "preflight_then_agent"
    );
    if auto.use_worktree && uses_agy_agent && effective_guardrail != "read_only" {
        if let Ok(handle) = crate::worktree::create_worktree(&ws.canon_root, &run_id) {
            worktree_branch = Some(handle.branch_name.clone());
            exec_root = handle.worktree_path.clone();
            state.agent_manager.attach_worktree(handle).await;
        }
    }

    let prompt_with_webhook = match webhook_payload.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(payload) => format!(
            "{}\n\n--- INCOMING WEBHOOK PAYLOAD ---\n{}",
            auto.prompt,
            payload.chars().take(4000).collect::<String>()
        ),
        None => auto.prompt.clone(),
    };

    let outcome: Result<(String, String, String, Option<i32>, Option<String>), String> =
        match auto.action_kind.as_str() {
            "shell" => {
                if effective_guardrail == "read_only" {
                    Err(format!(
                        "Workspace @{} berada dalam mode read_only; shell automation ditolak.",
                        ws.alias
                    ))
                } else {
                    match run_shell_via_jobs(
                        &state,
                        &exec_root,
                        &ws.alias,
                        &auto.shell_command,
                        &format!("auto:{}", auto.name),
                        auto.timeout_secs,
                        cancel_rx.clone(),
                    )
                    .await
                    {
                        Ok((code, out, was_cancelled)) => {
                            let status = if was_cancelled {
                                "cancelled"
                            } else if code == 0 {
                                "completed"
                            } else {
                                "failed"
                            };
                            let sum = format!("Shell exit {code}");
                            Ok((status.to_string(), sum, out, Some(code), None))
                        }
                        Err(e) => Err(e),
                    }
                }
            }
            "mcp_tool" => {
                let args: Value =
                    serde_json::from_str(&auto.mcp_tool_args_json).unwrap_or_else(|_| json!({}));
                let output = if auto.mcp_tool_name.contains("__") {
                    state
                        .mcp_hub
                        .call_downstream_tool_for_workspace(
                            &state,
                            "Automation",
                            &auto.mcp_tool_name,
                            args,
                            Some(&ws.alias),
                        )
                        .await
                } else {
                    crate::tools::execute_tool_with_context(
                        &state,
                        "Automation",
                        &auto.mcp_tool_name,
                        args,
                        Some(&ws.alias),
                    )
                    .await
                };
                let status = if output.is_error { "failed" } else { "completed" };
                let sum = format!(
                    "MCP tool '{}' {}",
                    auto.mcp_tool_name,
                    if output.is_error { "error" } else { "completed" }
                );
                Ok((status.to_string(), sum, output.text, None, None))
            }
            "agent_agy" => {
                match run_agy_action(
                    &state,
                    &auto,
                    &exec_root,
                    &effective_guardrail,
                    &prompt_with_webhook,
                    cancel_rx.clone(),
                )
                .await
                {
                    Ok((status, out, code, quota_hit, _cancelled)) => {
                        let paused = if quota_hit {
                            Some("Antigravity quota/rate-limit tercapai; cooldown aktif.".to_string())
                        } else {
                            None
                        };
                        let sum = if quota_hit {
                            "Paused: Antigravity quota limit".to_string()
                        } else {
                            out.lines().next().unwrap_or(&status).chars().take(120).collect()
                        };
                        Ok((status, sum, out, code, paused))
                    }
                    Err(e) => Err(e),
                }
            }
            "preflight_then_agent" => {
                if effective_guardrail == "read_only" {
                    Err(format!(
                        "Workspace @{} berada dalam mode read_only; preflight shell ditolak.",
                        ws.alias
                    ))
                } else {
                    match run_shell_via_jobs(
                        &state,
                        &exec_root,
                        &ws.alias,
                        &auto.shell_command,
                        &format!("preflight:{}", auto.name),
                        auto.timeout_secs.min(600),
                        cancel_rx.clone(),
                    )
                    .await
                    {
                        Ok((code, pre_out, was_cancelled)) => {
                            if was_cancelled {
                                Ok((
                                    "cancelled".to_string(),
                                    "Cancelled during preflight".to_string(),
                                    pre_out,
                                    Some(code),
                                    None,
                                ))
                            } else if !evaluate_preflight_escalation(
                                &auto.preflight_trigger,
                                code,
                                &pre_out,
                            ) {
                                Ok((
                                    "skipped".to_string(),
                                    "Preflight clean — AI escalation skipped".to_string(),
                                    pre_out,
                                    Some(code),
                                    None,
                                ))
                            } else {
                                let clipped_pre: String = pre_out.chars().take(4000).collect();
                                let escalated_prompt = format!(
                                    "{prompt_with_webhook}\n\n--- PREFLIGHT OUTPUT (exit {code}) ---\n{clipped_pre}"
                                );
                                match run_agy_action(
                                    &state,
                                    &auto,
                                    &exec_root,
                                    &effective_guardrail,
                                    &escalated_prompt,
                                    cancel_rx.clone(),
                                )
                                .await
                                {
                                    Ok((status, agy_out, agy_code, quota_hit, _)) => {
                                        let paused = if quota_hit {
                                            Some("Antigravity quota/rate-limit tercapai; cooldown aktif.".to_string())
                                        } else {
                                            None
                                        };
                                        let combined = format!(
                                            "=== PREFLIGHT (exit {code}) ===\n{clipped_pre}\n\n=== ANTIGRAVITY ===\n{agy_out}"
                                        );
                                        let sum = if quota_hit {
                                            "Paused: Antigravity quota limit".to_string()
                                        } else {
                                            format!("Escalated (preflight exit {code}) -> {status}")
                                        };
                                        Ok((status, sum, combined, agy_code, paused))
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
            }
            "agent_local" => {
                let model_ov = if auto.model_override.trim().is_empty() {
                    None
                } else {
                    Some(auto.model_override.clone())
                };
                match crate::local_agent::run_local_api_agent_turn(
                    state.clone(),
                    prompt_with_webhook,
                    format!("auto_{run_id}"),
                    ws.alias.clone(),
                    model_ov,
                    cancel_rx.clone(),
                )
                .await
                {
                    Ok(turn) => {
                        let status = if turn.cancelled {
                            "cancelled"
                        } else {
                            "completed"
                        };
                        let sum: String = turn
                            .reply
                            .lines()
                            .next()
                            .unwrap_or(status)
                            .chars()
                            .take(120)
                            .collect();
                        Ok((status.to_string(), sum, turn.reply, None, None))
                    }
                    Err(e) => Err(e),
                }
            }
            other => Err(format!("Action kind tidak dikenal: '{other}'")),
        };

    let elapsed_ms = started.elapsed().as_millis() as i64;
    let (status, summary, output_text, exit_code, error_text, paused_reason) = match outcome {
        Ok((st, sum, out, code, paused)) => (st, sum, out, code, None, paused),
        Err(err) => (
            "failed".to_string(),
            err.chars().take(120).collect(),
            String::new(),
            None,
            Some(err),
            None,
        ),
    };

    let mut artifact_id: Option<String> = None;
    if auto.save_artifact && (!output_text.trim().is_empty() || error_text.is_some()) {
        let md = format!(
            "# Automation Report: {}\n\n- **Run ID:** `{}`\n- **Trigger:** `{}`\n- **Action:** `{}`\n- **Status:** `{}`\n- **Duration:** {} ms{}\n\n## Summary\n{}\n\n## Output\n```\n{}\n```\n",
            auto.name,
            run_id,
            trigger_source,
            auto.action_kind,
            status,
            elapsed_ms,
            worktree_branch
                .as_deref()
                .map(|b| format!("\n- **Worktree Branch:** `{b}`"))
                .unwrap_or_default(),
            summary,
            if output_text.trim().is_empty() {
                error_text.as_deref().unwrap_or("(no output)")
            } else {
                &output_text
            }
        );
        if let Ok(doc) = state
            .artifact_store
            .upsert_artifact(
                &ws.clean_path,
                &ws.alias,
                &format!("automation_{run_id}"),
                ArtifactKind::ReviewNote,
                &format!("Auto: {}", auto.name),
                &md,
            )
            .await
        {
            artifact_id = Some(doc.id);
        }
    }

    state.automations.active_runs.write().await.remove(&run_id);
    state.automations.finish_run_record(
        &run_id,
        &auto.id,
        &status,
        elapsed_ms,
        exit_code,
        &summary,
        &output_text,
        worktree_branch.as_deref(),
        artifact_id.as_deref(),
        error_text.as_deref(),
        paused_reason.as_deref(),
    );

    let webhook_target = if auto.notify_webhook_url.eq_ignore_ascii_case("default") {
        resolve_webhook_url(&state).await
    } else if auto.notify_webhook_url.starts_with("http://")
        || auto.notify_webhook_url.starts_with("https://")
    {
        Some(auto.notify_webhook_url.clone())
    } else {
        None
    };
    if let Some(url) = webhook_target {
        spawn_webhook_notification(
            &state,
            url,
            json!({
                "event": "automation_run_finished",
                "automation_id": auto.id,
                "automation_name": auto.name,
                "run_id": run_id,
                "trigger_source": trigger_source,
                "status": status,
                "duration_ms": elapsed_ms,
                "summary": summary,
                "worktree_branch": worktree_branch,
                "error": error_text,
            }),
        );
    }

    emit_automation_updated(&state).await;
    state.emit_dashboard().await;
}

async fn emit_automation_updated(state: &AppState) {
    if let Some(app) = state.app_handle.read().await.clone() {
        let _ = app.emit("automation-updated", json!({ "ts": AppState::now_timestamp() }));
    }
}

#[derive(Debug, Deserialize)]
pub struct WebhookTriggerQuery {
    pub token: Option<String>,
    pub secret: Option<String>,
}

pub async fn handle_trigger_webhook(
    State(state): State<Arc<AppState>>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Query(wq): Query<WebhookTriggerQuery>,
    body: Bytes,
) -> impl IntoResponse {
    if body.len() > MAX_WEBHOOK_BODY_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "Webhook payload melebihi batas 8 KB" })),
        )
            .into_response();
    }

    let tok_q = TokenQuery {
        token: wq.token.clone(),
        workspace: None,
        profile: None,
        mode: None,
        surface: None,
        pack: None,
    };
    let principal = authenticate_request(&state, &headers, &tok_q, None).await;
    let is_master = matches!(principal, Some(AuthPrincipal::MasterToken));

    let Some(auto) = state.automations.get_automation(&id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("Automation '{id}' tidak ditemukan") })),
        )
            .into_response();
    };

    if !is_master {
        if auto.trigger_kind != "webhook" {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "Automation ini tidak diaktifkan untuk trigger webhook" })),
            )
                .into_response();
        }
        let provided = headers
            .get("x-airlock-automation-secret")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| wq.secret.as_deref().map(str::trim).filter(|s| !s.is_empty()));
        let authorized = provided
            .map(|p| !auto.webhook_secret.is_empty() && secure_token_eq(p, &auto.webhook_secret))
            .unwrap_or(false);
        if !authorized {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "Secret webhook atau master token tidak valid" })),
            )
                .into_response();
        }
    }

    if !auto.enabled {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("Automation '{}' sedang nonaktif", auto.name) })),
        )
            .into_response();
    }

    let payload_text = if body.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&body).to_string())
    };

    match trigger_automation_execution(state, auto, "webhook".to_string(), payload_text).await {
        Ok(run_id) => (
            StatusCode::ACCEPTED,
            Json(json!({
                "ok": true,
                "automation_id": id,
                "run_id": run_id,
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": err })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_input(name: &str) -> AutomationInput {
        AutomationInput {
            id: None,
            name: name.to_string(),
            description: "Test task".to_string(),
            enabled: true,
            workspace_alias: String::new(),
            trigger_kind: "cron".to_string(),
            interval_mins: 15,
            cron_expr: "*/15 * * * *".to_string(),
            webhook_secret: String::new(),
            action_kind: "shell".to_string(),
            shell_command: "cargo check".to_string(),
            preflight_trigger: "on_nonzero".to_string(),
            mcp_tool_name: String::new(),
            mcp_tool_args_json: "{}".to_string(),
            prompt: String::new(),
            model_override: String::new(),
            effort_override: String::new(),
            guardrail_override: None,
            use_worktree: false,
            agy_sandbox: true,
            timeout_secs: 120,
            overlap_policy: "skip_if_running".to_string(),
            catch_up_policy: "skip_missed".to_string(),
            notify_webhook_url: String::new(),
            save_artifact: true,
        }
    }

    #[test]
    fn test_cron_schedule_parse_and_next_after() {
        let sched = CronSchedule::parse("*/15 * * * *").unwrap();
        let base = Local.with_ymd_and_hms(2026, 12, 7, 10, 7, 30).unwrap();
        let next = sched.next_after(base).unwrap();
        assert_eq!(next.hour(), 10);
        assert_eq!(next.minute(), 15);

        let weekdays = CronSchedule::parse("0 9 * * 1-5").unwrap();
        // 2026-12-05 is Saturday; next weekday 09:00 must be Monday 2026-12-07
        let sat = Local.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap();
        let mon = weekdays.next_after(sat).unwrap();
        assert_eq!(mon.day(), 7);
        assert_eq!(mon.hour(), 9);
        assert_eq!(mon.minute(), 0);

        let dom_list = CronSchedule::parse("30 14 1,15 * *").unwrap();
        let dec2 = Local.with_ymd_and_hms(2026, 12, 2, 0, 0, 0).unwrap();
        let dec15 = dom_list.next_after(dec2).unwrap();
        assert_eq!(dec15.day(), 15);
        assert_eq!(dec15.hour(), 14);
        assert_eq!(dec15.minute(), 30);

        assert!(CronSchedule::parse("* * *").is_err());
        assert!(CronSchedule::parse("65 * * * *").is_err());
        assert!(CronSchedule::parse("*/0 * * * *").is_err());
    }

    #[tokio::test]
    async fn test_automation_crud_recovery_and_pruning() {
        let mgr = AutomationManager::new_in_memory();
        let created = mgr.upsert_automation(sample_input("Nightly Check")).await.unwrap();
        assert_eq!(created.name, "Nightly Check");
        assert!(created.next_run_epoch.is_some());

        // Simulate stale running run & missed past next_run_epoch
        {
            let conn = mgr.lock_conn();
            let past = Local::now().timestamp() - 3600;
            conn.execute(
                "UPDATE automations SET next_run_epoch=?2 WHERE id=?1",
                params![&created.id, past],
            )
            .unwrap();
        }
        mgr.insert_run_start(&AutomationRunRecord {
            id: "stale_run".to_string(),
            automation_id: created.id.clone(),
            automation_name: created.name.clone(),
            trigger_source: "schedule".to_string(),
            status: "running".to_string(),
            started_at: AppState::now_timestamp(),
            finished_at: None,
            duration_ms: 0,
            exit_code: None,
            summary: "Running".to_string(),
            output_text: String::new(),
            worktree_branch: None,
            artifact_id: None,
            error_text: None,
        });

        mgr.recover_on_startup();
        let recovered = mgr.get_automation(&created.id).await.unwrap();
        assert!(recovered.next_run_epoch.unwrap() > Local::now().timestamp());
        let runs = mgr.list_runs(Some(&created.id), 10);
        assert_eq!(runs[0].status, "failed");
        assert_eq!(runs[0].error_text.as_deref(), Some("Interrupted by restart"));

        // Ring buffer pruning check (205 runs -> max 200)
        for idx in 0..205 {
            let rid = format!("r_{idx:03}");
            mgr.insert_run_start(&AutomationRunRecord {
                id: rid.clone(),
                automation_id: created.id.clone(),
                automation_name: created.name.clone(),
                trigger_source: "manual".to_string(),
                status: "running".to_string(),
                started_at: format!("2026-12-07 10:{:02}:{:02}", idx / 60, idx % 60),
                finished_at: None,
                duration_ms: 0,
                exit_code: None,
                summary: "ok".to_string(),
                output_text: String::new(),
                worktree_branch: None,
                artifact_id: None,
                error_text: None,
            });
            mgr.finish_run_record(&rid, &created.id, "completed", 5, Some(0), "ok", "", None, None, None, None);
        }
        let all_runs = mgr.list_runs(None, 200);
        assert_eq!(all_runs.len(), MAX_RETAINED_RUNS);
    }

    #[test]
    fn test_preflight_escalation_logic() {
        assert!(!evaluate_preflight_escalation("on_nonzero", 0, "all good"));
        assert!(evaluate_preflight_escalation("on_nonzero", 1, "failed"));
        assert!(!evaluate_preflight_escalation("on_output", 0, "   \n"));
        assert!(evaluate_preflight_escalation("on_output", 0, "M src/main.rs"));
        assert!(evaluate_preflight_escalation("always", 0, ""));
    }

    #[tokio::test]
    async fn test_webhook_trigger_auth_and_dispatch() {
        let temp_dir = std::env::temp_dir().join("airlock_auto_webhook_test");
        let _ = std::fs::create_dir_all(&temp_dir);
        let state = Arc::new(AppState::new(temp_dir.clone()));

        let mut inp = sample_input("Webhook Test");
        inp.trigger_kind = "webhook".to_string();
        inp.webhook_secret = "sec_12345".to_string();
        inp.action_kind = "mcp_tool".to_string();
        inp.shell_command.clear();
        inp.mcp_tool_name = "list_workspaces".to_string();
        let auto = state.automations.upsert_automation(inp).await.unwrap();

        // Wrong secret -> 401
        let mut h_bad = HeaderMap::new();
        h_bad.insert("x-airlock-automation-secret", "wrong".parse().unwrap());
        let resp_bad = handle_trigger_webhook(
            State(state.clone()),
            AxumPath(auto.id.clone()),
            h_bad,
            Query(WebhookTriggerQuery { token: None, secret: None }),
            Bytes::new(),
        )
        .await
        .into_response();
        assert_eq!(resp_bad.status(), StatusCode::UNAUTHORIZED);

        // Valid secret -> 202
        let mut h_ok = HeaderMap::new();
        h_ok.insert("x-airlock-automation-secret", "sec_12345".parse().unwrap());
        let resp_ok = handle_trigger_webhook(
            State(state.clone()),
            AxumPath(auto.id.clone()),
            h_ok,
            Query(WebhookTriggerQuery { token: None, secret: None }),
            Bytes::from_static(br#"{"ref":"main"}"#),
        )
        .await
        .into_response();
        assert_eq!(resp_ok.status(), StatusCode::ACCEPTED);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
