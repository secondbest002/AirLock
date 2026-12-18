mod doctor;
mod install;
mod manifest;
mod pack_ui;
mod runtime;
mod vault;
#[cfg(test)]
mod tests;

pub use doctor::{
    preview_plugin_update, preview_plugin_update_pinned, run_plugin_doctor, scan_plugin_or_skills,
};
pub use install::{
    apply_plugin_update, build_plugin_summaries, build_plugin_summaries_with_runtime,
    cancel_staging, cleanup_stale_staging, confirm_install_plugin, detect_skill_collisions,
    inspect_plugin_source, inspect_plugin_source_pinned, materialize_plugin_mcp_configs,
    materialize_plugin_mcp_configs_with_runtime, toggle_plugin, uninstall_plugin,
    uninstall_plugin_with_options, update_plugin_secrets, verify_expected_commit_sha,
    PluginSourcePin,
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
    PluginUiManifest, PluginUpdateApplyResult, PluginUpdatePreview, SkillCollisionWarning,
    VaultSourceConfig, CURRENT_AIRLOCK_VERSION, CURRENT_PACK_API_VERSION,
    DEFAULT_NON_CODE_PACK_BUILTINS, PLUGIN_RUNTIME_READY_MARKER,
};
pub use pack_ui::{
    add_pack_workspace, invoke_pack_tool, list_bundled_plugins, list_pack_workspaces,
    remove_pack_workspace, resolve_pack_ui_asset, set_active_pack_workspace,
    sync_bundled_plugin_ui_assets, BundledPluginCandidate, PackToolCallResult, PackUiAssetError,
    PackUiAssetResponse, PackWorkspaceEntry, PackWorkspaceState, PACK_UI_CSP,
};
pub use runtime::{
    compute_runtime_deps_fingerprint, get_plugin_disk_usage, purge_plugin_runtime,
    sync_plugin_runtime,
};
pub use vault::{
    build_vault_catalog_views, build_vault_catalog_views_for_host, check_and_apply_vault_updates,
    fetch_vault_registry_http, is_valid_commit_sha, list_vault_catalog,
    parse_and_validate_vault_registry, read_cached_vault_registry, refresh_vault_source,
    refresh_vaults, remove_vault_source, resolve_effective_update_policy, set_plugin_dev_override,
    set_plugin_update_policy, stage_install_from_vault, upsert_vault_source,
    validate_git_ref_name, validate_vault_registry_url, vault_cache_path,
    write_cached_vault_registry, VaultCatalogEntryView, VaultCatalogSnapshot, VaultEntrySource,
    VaultFetchOutcome, VaultRegistry, VaultRegistryEntry, VaultUpdateCheckItem,
    VaultUpdateCheckReport, SUPPORTED_VAULT_SCHEMA_VERSION,
};

pub(crate) use pack_ui::list_all_pack_workspaces_map;
