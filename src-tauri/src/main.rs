#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tauri_mcp_hub::{
    automations, commands, config::AppConfig, jobs, mcp_server, oauth, plugins,
    process_util, snapshots, state::AppState, stdio_bridge, tunnel, webmcp_benchmark,
};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::Manager;
use tauri_plugin_clipboard_manager::ClipboardExt;

fn default_workspace_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

async fn shutdown_all_subsystems(state: &Arc<AppState>) {
    static SHUTDOWN_STARTED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if SHUTDOWN_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    state.automations.cancel_all_runs().await;
    jobs::stop_all_jobs(state).await;
    state.mcp_hub.shutdown_all().await;
    state.lsp_manager.shutdown_all().await;
    state.dap_manager.shutdown_all().await;
    state.pty_manager.shutdown_all().await;
    tunnel::stop_tunnel(state).await;
    mcp_server::stop_server(state).await;
}

async fn build_pack_ui_http_response(
    state: &AppState,
    raw_uri: &str,
) -> tauri::http::Response<Vec<u8>> {
    match plugins::resolve_pack_ui_asset(state, raw_uri).await {
        Ok(asset) => tauri::http::Response::builder()
            .status(tauri::http::StatusCode::OK)
            .header(tauri::http::header::CONTENT_TYPE, asset.content_type)
            .header(tauri::http::header::CACHE_CONTROL, asset.cache_control)
            .header("Content-Security-Policy", asset.csp)
            .header("X-Content-Type-Options", "nosniff")
            .header("Referrer-Policy", "no-referrer")
            .header(
                "Permissions-Policy",
                "camera=(), geolocation=(), microphone=()",
            )
            .header("Access-Control-Allow-Origin", "*")
            .body(asset.body)
            .unwrap_or_else(|_| tauri::http::Response::new(Vec::new())),
        Err(err) => {
            let status = tauri::http::StatusCode::from_u16(err.status)
                .unwrap_or(tauri::http::StatusCode::FORBIDDEN);
            tauri::http::Response::builder()
                .status(status)
                .header(tauri::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .header("Content-Security-Policy", "default-src 'none'")
                .header("X-Content-Type-Options", "nosniff")
                .body(err.message.into_bytes())
                .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
        }
    }
}

fn main() {
    process_util::suppress_windows_error_dialogs();
    if std::env::args().any(|a| a == "--stdio") {
        std::process::exit(stdio_bridge::run_stdio_bridge());
    }
    if std::env::args().any(|a| a == "--benchmark-webmcp") {
        let json_output = std::env::args().any(|a| a == "--json");
        std::process::exit(webmcp_benchmark::run_benchmark_cli(json_output));
    }

    if snapshots::is_portable_mode() {
        let wv2_dir = snapshots::default_data_dir().join("webview2");
        let _ = std::fs::create_dir_all(&wv2_dir);
        if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none() {
            std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &wv2_dir);
        }
    }

    let app_state = Arc::new(AppState::new_persistent(
        default_workspace_dir(),
        AppState::default_auth_file_path(),
        AppConfig::default_path(),
    ));
    let state_setup = app_state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(app_state)
        .register_asynchronous_uri_scheme_protocol("airlock-pack", |ctx, request, responder| {
            let state = ctx.app_handle().state::<Arc<AppState>>().inner().clone();
            let raw_uri = request.uri().to_string();
            tauri::async_runtime::spawn(async move {
                let response = build_pack_ui_http_response(&state, &raw_uri).await;
                responder.respond(response);
            });
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<Arc<AppState>>();
                if state.close_to_tray.load(Ordering::SeqCst) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            let state_for_handle = state_setup.clone();
            tauri::async_runtime::spawn(async move {
                *state_for_handle.app_handle.write().await = Some(handle);
                plugins::cleanup_stale_staging(&state_for_handle.plugins_dir());
                let _ = plugins::sync_bundled_plugin_ui_assets(&state_for_handle).await;
                let _ = state_for_handle.refresh_skills().await;
                let _ = mcp_server::start_server(state_for_handle.clone()).await;
                tunnel::sync_existing_tailscale_funnel(state_for_handle.clone()).await;
                let cfgs = state_for_handle.resolved_downstream_mcps().await;
                if !cfgs.is_empty() {
                    let ready_cfgs = state_for_handle.filter_ready_downstream_mcps(&cfgs).await;
                    if !ready_cfgs.is_empty() {
                        state_for_handle
                            .mcp_hub
                            .refresh_all_with_cache(
                                &state_for_handle.http_client,
                                &ready_cfgs,
                                state_for_handle.mcp_tool_cache_path().as_deref(),
                            )
                            .await;
                    }
                }
                state_for_handle.emit_dashboard().await;
                automations::spawn_automation_scheduler(state_for_handle.clone());
            });

            // Auto-Kill Idle watcher
            let state_for_idle = state_setup.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    state_for_idle.mcp_tasks.gc_expired_tasks().await;
                    let _ = oauth::prune_stale_oauth_clients(
                        &state_for_idle,
                        oauth::STALE_OAUTH_CLIENT_MAX_AGE_SECS,
                    )
                    .await;
                    state_for_idle
                        .lsp_manager
                        .reap_idle_servers(Duration::from_secs(
                            tauri_mcp_hub::system_profile::SystemProfile::current()
                                .lsp_idle_timeout_secs(),
                        ))
                        .await;
                    let downstream_cfgs = state_for_idle.resolved_downstream_mcps().await;
                    let _ = state_for_idle
                        .mcp_hub
                        .recycle_idle_servers(&downstream_cfgs)
                        .await;
                    let timeout_mins = state_for_idle.idle_timeout_mins.load(Ordering::SeqCst);
                    if timeout_mins == 0 {
                        continue;
                    }
                    let active_network = state_for_idle.server_running.load(Ordering::SeqCst)
                        || state_for_idle.tunnel_running.load(Ordering::SeqCst);
                    if !active_network {
                        continue;
                    }
                    let elapsed = state_for_idle.last_activity.read().await.elapsed();
                    if elapsed >= Duration::from_secs(timeout_mins * 60) {
                        tunnel::stop_tunnel(&state_for_idle).await;
                        mcp_server::stop_server(&state_for_idle).await;
                    }
                }
            });

            // Lightweight startup Vault update check (delayed 5s, non-blocking, ETag-cached)
            let state_for_vault = state_setup.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let has_enabled_vault = {
                    let cfg = state_for_vault.config.read().await;
                    cfg.vault_sources.iter().any(|v| v.enabled)
                };
                if has_enabled_vault {
                    let report =
                        plugins::check_and_apply_vault_updates(state_for_vault.clone(), true).await;
                    if report.items.iter().any(|i| i.action == "auto_updated") {
                        state_for_vault.emit_dashboard().await;
                    }
                }
            });

            // System Tray setup
            let toggle_item =
                MenuItem::with_id(app, "toggle_server", "Toggle MCP Server", true, None::<&str>)?;
            let copy_item =
                MenuItem::with_id(app, "copy_mcp", "Copy MCP URL + Token", true, None::<&str>)?;
            let show_item =
                MenuItem::with_id(app, "open_dashboard", "Open Dashboard", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let tray_menu =
                Menu::with_items(app, &[&toggle_item, &copy_item, &show_item, &quit_item])?;

            let state_for_tray = state_setup.clone();
            let mut tray_builder = TrayIconBuilder::new()
                .menu(&tray_menu)
                .tooltip("Airlock — MCP Bridge & Studio");

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }

            tray_builder
                .on_menu_event(move |app, event| {
                    let st = state_for_tray.clone();
                    match event.id.as_ref() {
                        "open_dashboard" => {
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.unminimize();
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                        "toggle_server" => {
                            tauri::async_runtime::spawn(async move {
                                if st.server_running.load(Ordering::SeqCst) {
                                    mcp_server::stop_server(&st).await;
                                } else {
                                    let _ = mcp_server::start_server(st).await;
                                }
                            });
                        }
                        "copy_mcp" => {
                            let app_clone = app.clone();
                            tauri::async_runtime::spawn(async move {
                                let snap = st.snapshot().await;
                                let base = snap
                                    .tunnel_url
                                    .unwrap_or_else(|| format!("http://127.0.0.1:{}", snap.server_port));
                                let full_url = format!("{base}/mcp/{}", snap.auth_token);
                                let _ = app_clone.clipboard().write_text(full_url);
                            });
                        }
                        "quit" => {
                            let app_clone = app.clone();
                            tauri::async_runtime::spawn(async move {
                                shutdown_all_subsystems(&st).await;
                                app_clone.exit(0);
                            });
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.unminimize();
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                })
                .build(app)?;

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::workspace::get_dashboard_state,
            commands::workspace::set_workspace_root,
            commands::workspace::add_workspace,
            commands::workspace::update_workspace,
            commands::workspace::remove_workspace,
            commands::workspace::set_default_workspace,
            commands::bridge::start_mcp_server,
            commands::bridge::stop_mcp_server,
            commands::bridge::start_tunnel,
            commands::bridge::stop_tunnel,
            commands::bridge::rotate_auth_token,
            commands::bridge::set_idle_timeout,
            commands::bridge::run_tool_direct,
            commands::bridge::run_webmcp_playground,
            commands::bridge::run_webmcp_benchmark_ui,
            commands::bridge::revert_audit_entry,
            commands::bridge::resolve_oauth_consent,
            commands::bridge::update_oauth_client_policy,
            commands::bridge::revoke_oauth_client,
            commands::bridge::revoke_all_oauth,
            commands::bridge::update_app_settings,
            commands::bridge::update_webmcp_settings,
            commands::workspace::sync_workspace_handoff_now,
            commands::workspace::get_antigravity_handoff_prompt,
            commands::workspace::toggle_pin_workspace,
            commands::bridge::set_server_port,
            commands::bridge::configure_cloudflare_named,
            commands::bridge::clear_tunnel_logs,
            commands::bridge::clear_http_traffic,
            commands::bridge::run_self_diagnostic,
            commands::workspace::open_in_editor,
            commands::workspace::set_guardrail_mode,
            commands::bridge::resolve_tool_approval,
            commands::bridge::resolve_mcp_elicitation,
            commands::bridge::stop_lsp_server,
            commands::bridge::revert_audit_group,
            commands::bridge::create_restore_point,
            commands::bridge::list_restore_points,
            commands::bridge::get_restore_point_diff,
            commands::bridge::restore_workspace_to_point,
            commands::bridge::list_background_jobs,
            commands::bridge::get_background_job_logs,
            commands::bridge::get_background_job_logs_delta,
            commands::bridge::stop_background_job,
            commands::bridge::clear_finished_jobs,
            commands::bridge::upsert_downstream_mcp,
            commands::bridge::remove_downstream_mcp,
            commands::bridge::refresh_downstream_mcp,
            commands::workspace::list_workflows,
            commands::workspace::get_workspace_hooks_status,
            commands::workspace::trust_workspace_hooks,
            commands::plugins::list_skills,
            commands::plugins::get_skill_detail,
            commands::plugins::toggle_skill_enabled,
            commands::plugins::create_global_skill,
            commands::plugins::rescan_skills,
            commands::plugins::update_skill_discovery_settings,
            commands::plugins::trust_all_workspace_skills,
            commands::plugins::inspect_plugin_source,
            commands::plugins::cancel_plugin_staging,
            commands::plugins::confirm_install_plugin,
            commands::plugins::toggle_plugin,
            commands::plugins::update_plugin_secrets,
            commands::plugins::sync_plugin_runtime,
            commands::plugins::get_plugin_disk_usage,
            commands::plugins::purge_plugin_runtime,
            commands::plugins::uninstall_plugin,
            commands::plugins::invoke_pack_tool,
            commands::plugins::list_pack_workspaces,
            commands::plugins::add_pack_workspace,
            commands::plugins::set_active_pack_workspace,
            commands::plugins::remove_pack_workspace,
            commands::packs::list_airpacks,
            commands::packs::list_workspaces_by_pack,
            commands::packs::register_pack_workspace,
            commands::packs::set_default_pack_workspace,
            commands::packs::remove_pack_workspace_unified,
            commands::handoff::list_handoff_targets,
            commands::handoff::preview_handoff_payload,
            commands::handoff::execute_cross_pack_handoff,
            commands::handoff::list_cross_pack_handoffs,
            commands::handoff::revert_cross_pack_handoff,
            commands::plugins::list_bundled_plugins,
            commands::plugins::scan_plugin_or_skills,
            commands::plugins::run_plugin_doctor,
            commands::plugins::update_plugin_preview,
            commands::plugins::apply_plugin_update,
            commands::plugins::check_vault_updates,
            commands::plugins::list_vault_catalog,
            commands::plugins::refresh_vaults,
            commands::plugins::install_from_vault,
            commands::plugins::set_plugin_update_policy,
            commands::plugins::set_plugin_dev_override,
            commands::plugins::upsert_vault_source,
            commands::plugins::remove_vault_source,
            commands::bridge::check_for_updates,
            commands::bridge::download_and_verify_update,
            commands::bridge::launch_verified_update,
            commands::bridge::get_usage_summary,
            commands::bridge::update_usage_quota,
            commands::bridge::export_encrypted_vault,
            commands::bridge::import_encrypted_vault,
            commands::bridge::export_settings_json,
            commands::bridge::import_settings_json,
            commands::memory::verification_ledger_list,
            commands::memory::get_circuit_breaker_status,
            commands::memory::reset_circuit_breaker,
            commands::memory::memory_list,
            commands::memory::memory_set_trust,
            commands::memory::memory_promote_to_skill,
            commands::memory::memory_deprecate,
            commands::memory::memory_delete,
            commands::memory::list_skill_drafts,
            commands::memory::approve_skill_draft,
            commands::memory::reject_skill_draft,
            commands::automations::get_agy_status,
            commands::automations::register_airlock_mcp_in_agy,
            commands::automations::list_automations,
            commands::automations::upsert_automation,
            commands::automations::toggle_automation,
            commands::automations::clear_automation_pause,
            commands::automations::delete_automation,
            commands::automations::run_automation_now,
            commands::automations::cancel_automation_run,
            commands::automations::list_automation_runs
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                let state = app_handle.state::<Arc<AppState>>();
                tauri::async_runtime::block_on(shutdown_all_subsystems(state.inner()));
            }
        });
}

