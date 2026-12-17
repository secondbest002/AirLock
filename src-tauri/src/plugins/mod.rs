mod doctor;
mod install;
mod manifest;
mod pack_ui;
mod runtime;
#[cfg(test)]
mod tests;

pub use doctor::{preview_plugin_update, run_plugin_doctor, scan_plugin_or_skills};
pub use install::{
    build_plugin_summaries, build_plugin_summaries_with_runtime, cancel_staging,
    cleanup_stale_staging, confirm_install_plugin, inspect_plugin_source,
    materialize_plugin_mcp_configs, materialize_plugin_mcp_configs_with_runtime, toggle_plugin,
    uninstall_plugin, uninstall_plugin_with_options, update_plugin_secrets,
};
pub use manifest::{
    check_plugin_compatibility, default_plugin_update_policy, effective_plugin_pack,
    effective_plugin_runtime, effective_plugin_ui, extract_secret_placeholders,
    interpolate_plugin_vars, interpolate_secret_str, is_plugin_runtime_provisioned,
    normalize_update_policy, parse_semver_triplet, resolve_pack_policy, sanitize_plugin_slug,
    validate_git_url, validate_plugin_id_segment, InstalledPluginRecord, PackPolicy,
    PackPolicyKind, PluginCompatibility, PluginCompatibilityStatus, PluginDiskUsage,
    PluginDoctorIssue, PluginDoctorReport, PluginInstallPreview, PluginManifest, PluginMcpFile,
    PluginMcpPreviewItem, PluginMcpServerDef, PluginPackManifest, PluginRuntimeExtra,
    PluginRuntimeManifest, PluginRuntimeSyncResult, PluginStagingEntry, PluginSummary,
    PluginUiManifest, PluginUpdatePreview, VaultSourceConfig, CURRENT_AIRLOCK_VERSION,
    CURRENT_PACK_API_VERSION, DEFAULT_NON_CODE_PACK_BUILTINS, PLUGIN_RUNTIME_READY_MARKER,
};
pub use pack_ui::{
    add_pack_workspace, invoke_pack_tool, list_bundled_plugins, list_pack_workspaces,
    remove_pack_workspace, resolve_pack_ui_asset, set_active_pack_workspace,
    sync_bundled_plugin_ui_assets, BundledPluginCandidate, PackToolCallResult, PackUiAssetError,
    PackUiAssetResponse, PackWorkspaceEntry, PackWorkspaceState, PACK_UI_CSP,
};
pub use runtime::{get_plugin_disk_usage, purge_plugin_runtime, sync_plugin_runtime};

pub(crate) use pack_ui::list_all_pack_workspaces_map;
