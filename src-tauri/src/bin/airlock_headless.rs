//! `airlock-headless` — Zero-GUI Airlock MCP Server for Linux VPS / GitHub Codespaces.
//!
//! Usage:
//!   airlock-headless [--port 4000] [--token <secret>] [--guardrail autonomous]
//!                    [--workspace @alias=/path/to/repo]...
//!
//! Environment overrides:
//!   AIRLOCK_PORT        TCP port (default: config.json or 4000)
//!   AIRLOCK_TOKEN       Bearer / URL token override
//!   AIRLOCK_WORKSPACES  Comma-separated `@alias=/path` list
//!   AIRLOCK_GUARDRAIL   Default guardrail mode (`autonomous` | `read_only` | `ask`)

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tauri_mcp_hub::config::AppConfig;
use tauri_mcp_hub::state::AppState;
use tauri_mcp_hub::workspace::WorkspaceProfile;
use tauri_mcp_hub::{mcp_server, oauth, process_util};

struct HeadlessArgs {
    port: Option<u16>,
    token: Option<String>,
    guardrail: Option<String>,
    workspaces: Vec<(String, PathBuf)>,
}

fn parse_guardrail(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "autonomous" | "auto" => Some("autonomous".to_string()),
        "read_only" | "readonly" | "ro" => Some("read_only".to_string()),
        "safe_edit" | "safe-edit" | "ask" | "hitl" => Some("safe_edit".to_string()),
        _ => None,
    }
}

fn parse_workspace_spec(spec: &str) -> Option<(String, PathBuf)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((alias, path)) = trimmed.split_once('=') {
        let clean_alias = alias.trim().trim_start_matches('@').to_string();
        let clean_path = PathBuf::from(path.trim());
        if !clean_alias.is_empty() {
            return Some((clean_alias, clean_path));
        }
    }
    let path = PathBuf::from(trimmed);
    let alias = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace")
        .to_string();
    Some((alias, path))
}

fn parse_args() -> HeadlessArgs {
    let mut out = HeadlessArgs {
        port: std::env::var("AIRLOCK_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok()),
        token: std::env::var("AIRLOCK_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        guardrail: std::env::var("AIRLOCK_GUARDRAIL")
            .ok()
            .and_then(|v| parse_guardrail(&v)),
        workspaces: Vec::new(),
    };

    if let Ok(env_ws) = std::env::var("AIRLOCK_WORKSPACES") {
        for part in env_ws.split(',') {
            if let Some(pair) = parse_workspace_spec(part) {
                out.workspaces.push(pair);
            }
        }
    }

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "airlock-headless v{}\n\n\
                     USAGE:\n  airlock-headless [OPTIONS]\n\n\
                     OPTIONS:\n  \
                     --port <PORT>                Port to bind (default: config or 4000)\n  \
                     --token <TOKEN>              Override MCP auth token\n  \
                     --guardrail <MODE>           autonomous | read_only | ask (default: autonomous)\n  \
                     --workspace <@alias=PATH>    Mount a workspace (repeatable)\n  \
                     -h, --help                   Show this help",
                    env!("CARGO_PKG_VERSION")
                );
                std::process::exit(0);
            }
            "--port" | "-p" => {
                if let Some(val) = args.next() {
                    if let Ok(p) = val.parse::<u16>() {
                        out.port = Some(p);
                    }
                }
            }
            "--token" | "-t" => {
                if let Some(val) = args.next() {
                    let clean = val.trim().to_string();
                    if !clean.is_empty() {
                        out.token = Some(clean);
                    }
                }
            }
            "--guardrail" | "-g" => {
                if let Some(val) = args.next() {
                    out.guardrail = parse_guardrail(&val);
                }
            }
            "--workspace" | "-w" => {
                if let Some(val) = args.next() {
                    if let Some(pair) = parse_workspace_spec(&val) {
                        out.workspaces.push(pair);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[tokio::main]
async fn main() {
    process_util::suppress_windows_error_dialogs();
    let cli = parse_args();

    let default_dir = cli
        .workspaces
        .first()
        .map(|(_, p)| p.clone())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    let state = Arc::new(AppState::new_persistent(
        default_dir,
        AppState::default_auth_file_path(),
        AppConfig::default_path(),
    ));

    // Headless mode has no desktop GUI to display OAuth consent popups;
    // keep consent enforcement enabled so unapproved OAuth clients fail closed.
    // Access for automation is via the secret /mcp/<token> endpoint or pre-trusted clients.
    state.require_oauth_consent.store(true, Ordering::SeqCst);

    // Apply CLI/env overrides cleanly
    if let Some(port) = cli.port {
        state.server_port.store(port, Ordering::SeqCst);
    }
    if let Some(tok) = cli.token {
        *state.auth_token.write().await = tok;
    }

    let guardrail_mode = cli.guardrail.unwrap_or_else(|| "autonomous".to_string());
    if guardrail_mode == "safe_edit" {
        eprintln!(
            "[airlock-headless] WARNING: Guardrail mode is 'safe_edit' (HITL). \
             No desktop GUI approval dialog is attached in headless mode; mutative tool calls \
             requiring HITL will wait for an external approval channel or time out."
        );
    }
    *state.guardrail_mode.write().await = guardrail_mode.clone();
    {
        let mut cfg = state.config.write().await;
        cfg.guardrail_mode = guardrail_mode.clone();
        if !cli.workspaces.is_empty() {
            for (idx, (alias, path)) in cli.workspaces.iter().enumerate() {
                let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
                let path_str = canon.to_string_lossy().to_string();
                let ws_id = format!("ws-headless-{idx}");
                if let Some(existing) = cfg
                    .workspaces
                    .iter_mut()
                    .find(|w| w.alias.eq_ignore_ascii_case(alias) || w.path == path_str)
                {
                    existing.alias = alias.clone();
                    existing.path = path_str;
                    existing.enabled = true;
                    existing.guardrail_override = Some(guardrail_mode.clone());
                } else {
                    if idx == 0 && cfg.default_workspace_id.is_none() {
                        cfg.default_workspace_id = Some(ws_id.clone());
                    }
                    cfg.workspaces.push(WorkspaceProfile {
                        id: ws_id,
                        alias: alias.clone(),
                        path: path_str,
                        enabled: true,
                        guardrail_override: Some(guardrail_mode.clone()),
                        allow_sensitive_override: None,
                        extra_sensitive_patterns: Vec::new(),
                        pinned: false,
                    });
                }
            }
        }
    }

    if let Err(err) = mcp_server::start_server(state.clone()).await {
        eprintln!("[airlock-headless] Failed to start MCP server: {err}");
        std::process::exit(1);
    }

    let port = state.server_port.load(Ordering::SeqCst);
    let token = state.auth_token.read().await.clone();
    let ws_list: Vec<String> = state
        .config
        .read()
        .await
        .workspaces
        .iter()
        .filter(|w| w.enabled)
        .map(|w| format!("@{} -> {}", w.alias, w.path))
        .collect();

    let show_token = std::env::var("AIRLOCK_PRINT_TOKEN")
        .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
        .unwrap_or(false);
    let display_token = if show_token {
        token.clone()
    } else {
        "<redacted; set AIRLOCK_PRINT_TOKEN=1 to print>".to_string()
    };

    println!("============================================================");
    println!(" Airlock Headless MCP Server v{}", env!("CARGO_PKG_VERSION"));
    println!(" Local Endpoint : http://127.0.0.1:{port}/mcp/{display_token}");
    println!(" Health Check   : http://127.0.0.1:{port}/health");
    println!(" Guardrail Mode : {:?}", guardrail_mode);
    println!(" Workspaces ({}):", ws_list.len());
    for ws in &ws_list {
        println!("   - {ws}");
    }
    println!(" Tailscale Hint : tailscale funnel --bg {port}");
    println!("============================================================");

    // Spawn background task automation scheduler
    tauri_mcp_hub::automations::spawn_automation_scheduler(state.clone());

    // Background GC loop (expired MCP tasks, stale OAuth, idle LSP & downstream MCPs)
    let state_gc = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            state_gc.mcp_tasks.gc_expired_tasks().await;
            let _ = oauth::prune_stale_oauth_clients(
                &state_gc,
                oauth::STALE_OAUTH_CLIENT_MAX_AGE_SECS,
            )
            .await;
            state_gc
                .lsp_manager
                .reap_idle_servers(Duration::from_secs(300))
                .await;
            let downstream_cfgs = state_gc.resolved_downstream_mcps().await;
            let _ = state_gc
                .mcp_hub
                .recycle_idle_servers(&downstream_cfgs)
                .await;
        }
    });

    // Wait for Ctrl+C / SIGTERM
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    println!("\n[airlock-headless] Shutting down...");
    state.automations.cancel_all_runs().await;
    mcp_server::stop_server(&state).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_guardrail_maps_ask_and_hitl_to_safe_edit() {
        assert_eq!(parse_guardrail("autonomous"), Some("autonomous".to_string()));
        assert_eq!(parse_guardrail("read_only"), Some("read_only".to_string()));
        assert_eq!(parse_guardrail("ask"), Some("safe_edit".to_string()));
        assert_eq!(parse_guardrail("hitl"), Some("safe_edit".to_string()));
        assert_eq!(parse_guardrail("safe_edit"), Some("safe_edit".to_string()));
    }
}
