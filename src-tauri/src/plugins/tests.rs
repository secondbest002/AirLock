use super::install::copy_plugin_tree_recursive;
use super::runtime::{build_uv_sync_spec, sync_plugin_runtime_with_program};
use super::*;
use crate::config::DownstreamMcpConfig;
use crate::plugin_scanner::{evaluate_install_policy, InstallPolicyDecision, ScanSeverity};
use crate::secrets::{ProviderSecrets, SecretsStore};
use crate::state::AppState;
use crate::workspace::clean_path_string;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn test_git_url_validation_blocks_option_injection() {
    assert!(validate_git_url("--upload-pack=calc.exe").is_err());
    assert!(validate_git_url("-c core.sshCommand=evil https://github.com/a/b").is_err());
    assert!(validate_git_url("file:///C:/Windows/System32").is_err());
    assert!(validate_git_url("ext::sh -c evil").is_err());
    assert!(validate_git_url("http://example.com/repo.git").is_err());
    assert!(validate_git_url("").is_err());

    assert!(validate_git_url("https://github.com/modelcontextprotocol/servers.git").is_ok());
    assert!(validate_git_url("git@github.com:modelcontextprotocol/servers.git").is_ok());
    assert!(validate_git_url("http://127.0.0.1:8080/test-plugin.git").is_ok());
}

#[tokio::test]
async fn test_plugin_mcp_secret_interpolation_never_leaks_to_config_json() {
    let base = std::env::temp_dir().join("smart_mcp_plugin_secret_interp_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("sample_plugin");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&pkg_dir).unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{"name":"VaultProbe","version":"1.2.0","description":"Tests secret interpolation"}"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("mcp.json"),
        r#"{
          "mcpServers": {
            "probe": {
              "transport": "http",
              "url": "http://127.0.0.1:59999/mcp",
              "headers": {
                "Authorization": "Bearer ${SECRET:API_KEY}",
                "X-Custom-Key": "${SECRET:EXTRA_KEY}"
              },
              "env": {
                "INTERNAL_TOKEN": "${SECRET:API_KEY}"
              }
            }
          }
        }"#,
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let preview = inspect_plugin_source(
        &state,
        "local",
        pkg_dir.to_str().unwrap(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(preview.required_secrets, vec!["API_KEY", "EXTRA_KEY"]);

    let mut sec_vals = HashMap::new();
    sec_vals.insert("API_KEY".to_string(), "super-secret-api-key-value".to_string());
    sec_vals.insert("EXTRA_KEY".to_string(), "extra-secret-header-value".to_string());

    let installed = confirm_install_plugin(&state, &preview.staging_id, false, sec_vals, None, None, false)
        .await
        .unwrap();
    toggle_plugin(&state, &installed.id, true).await.unwrap();

    let resolved = state.resolved_downstream_mcps().await;
    let probe = resolved
        .iter()
        .find(|c| c.plugin_id.as_deref() == Some(installed.id.as_str()))
        .expect("materialized plugin MCP should be present");
    assert_eq!(probe.bearer_token, "super-secret-api-key-value");
    assert_eq!(
        probe.headers.get("X-Custom-Key").map(String::as_str),
        Some("extra-secret-header-value")
    );
    assert_eq!(
        probe.env.get("INTERNAL_TOKEN").map(String::as_str),
        Some("super-secret-api-key-value")
    );

    // config.json must stay completely clean of secret values and plugin materialized configs
    let cfg_on_disk = fs::read_to_string(data_dir.join("config.json")).unwrap();
    assert!(!cfg_on_disk.contains("super-secret-api-key-value"));
    assert!(!cfg_on_disk.contains("extra-secret-header-value"));

    // DPAPI SecretsStore persists the plugin secrets safely
    let vault = SecretsStore::new_persistent(data_dir.clone()).load();
    assert_eq!(
        vault
            .plugin_secrets
            .get(&installed.id)
            .and_then(|m| m.get("API_KEY"))
            .map(String::as_str),
        Some("super-secret-api-key-value")
    );

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_plugin_install_toggle_and_uninstall_lifecycle() {
    let base = std::env::temp_dir().join("smart_mcp_plugin_lifecycle_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("bundle_plugin");
    fs::create_dir_all(pkg_dir.join("skills/bundle-helper/references")).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{"name":"BundleSuite","version":"2.0.0","description":"Bundled skill + MCP"}"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("mcp.json"),
        r#"{"mcpServers":{"docs":{"transport":"http","url":"http://127.0.0.1:59998/mcp"}}}"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("skills/bundle-helper/SKILL.md"),
        "---\nname: bundle-helper\ndescription: Skill from BundleSuite\n---\nHelper steps",
    )
    .unwrap();
    fs::write(
        pkg_dir.join("skills/bundle-helper/references/ref.txt"),
        "ref data",
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(preview.skills.len(), 1);
    assert_eq!(preview.mcp_servers.len(), 1);

    let record = confirm_install_plugin(&state, &preview.staging_id, false, HashMap::new(), None, None, false)
        .await
        .unwrap();
    assert!(!record.enabled);
    assert_eq!(
        state
            .skills_cache
            .read()
            .await
            .iter()
            .filter(|s| s.summary.plugin_id.as_deref() == Some(record.id.as_str()))
            .count(),
        0
    );

    // Enable -> skill and downstream MCP appear
    toggle_plugin(&state, &record.id, true).await.unwrap();
    assert_eq!(
        state
            .skills_cache
            .read()
            .await
            .iter()
            .filter(|s| s.summary.plugin_id.as_deref() == Some(record.id.as_str()))
            .count(),
        1
    );
    assert_eq!(state.resolved_downstream_mcps().await.len(), 1);

    // Disable -> skill and downstream MCP disappear immediately
    toggle_plugin(&state, &record.id, false).await.unwrap();
    assert_eq!(
        state
            .skills_cache
            .read()
            .await
            .iter()
            .filter(|s| s.summary.plugin_id.as_deref() == Some(record.id.as_str()))
            .count(),
        0
    );
    assert!(state.resolved_downstream_mcps().await.is_empty());

    // Re-enable then uninstall -> everything cleaned from config, disk, skills, secrets
    toggle_plugin(&state, &record.id, true).await.unwrap();
    let mut sec = HashMap::new();
    sec.insert("TOKEN".to_string(), "temp_tok".to_string());
    update_plugin_secrets(&state, &record.id, sec)
        .await
        .unwrap();

    let install_dir = PathBuf::from(&record.install_dir);
    assert!(install_dir.exists());

    uninstall_plugin(&state, &record.id).await.unwrap();
    assert!(!install_dir.exists());
    assert!(state.config.read().await.installed_plugins.is_empty());
    assert_eq!(
        state
            .skills_cache
            .read()
            .await
            .iter()
            .filter(|s| s.summary.plugin_id.as_deref() == Some(record.id.as_str()))
            .count(),
        0
    );
    assert!(state.resolved_downstream_mcps().await.is_empty());
    assert!(!state
        .provider_secrets
        .read()
        .await
        .plugin_secrets
        .contains_key(&record.id));

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_plugin_object_author_keywords_and_claude_gemini_manifests() {
    let base = std::env::temp_dir().join("smart_mcp_plugin_object_author_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let mwg_dir = base.join("mwg_like");
    let claude_dir = base.join("claude_like");
    fs::create_dir_all(mwg_dir.join("skills/modern-web-guidance")).unwrap();
    fs::create_dir_all(claude_dir.join(".claude-plugin")).unwrap();
    fs::create_dir_all(claude_dir.join("skills/helper")).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    fs::write(
        mwg_dir.join("plugin.json"),
        r#"{
          "name": "modern-web-guidance-plugin",
          "displayName": "Modern Web Guidance",
          "version": "1.0.1",
          "description": "Web best practices",
          "author": { "name": "Google Chrome", "url": "https://developer.chrome.com" },
          "keywords": ["web", "html", "css"]
        }"#,
    )
    .unwrap();
    fs::write(
        mwg_dir.join("skills/modern-web-guidance/SKILL.md"),
        "---\nname: modern-web-guidance\ndescription: Web APIs\n---\nInstructions",
    )
    .unwrap();

    fs::write(
        claude_dir.join(".claude-plugin/plugin.json"),
        r#"{
          "name": "claude-ext",
          "version": "0.2.0",
          "description": "Claude style manifest",
          "author": { "name": "Google", "email": "dev@example.com" }
        }"#,
    )
    .unwrap();
    fs::write(
        claude_dir.join(".mcp.json"),
        r#"{"mcpServers":{"web":{"type":"http","httpUrl":"http://127.0.0.1:59997/mcp"}}}"#,
    )
    .unwrap();
    fs::write(
        claude_dir.join("skills/helper/SKILL.md"),
        "---\nname: helper\ndescription: Helper\n---\nHelp",
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let mwg_preview =
        inspect_plugin_source(&state, "local", mwg_dir.to_str().unwrap(), None)
            .await
            .unwrap();
    assert_eq!(mwg_preview.manifest.name, "modern-web-guidance-plugin");
    assert_eq!(
        mwg_preview.manifest.author.as_deref(),
        Some("Google Chrome (https://developer.chrome.com)")
    );
    assert_eq!(mwg_preview.manifest.tags, vec!["web", "html", "css"]);
    assert_eq!(mwg_preview.skills.len(), 1);
    cancel_staging(&state, &mwg_preview.staging_id).await;

    let claude_preview =
        inspect_plugin_source(&state, "local", claude_dir.to_str().unwrap(), None)
            .await
            .unwrap();
    assert_eq!(claude_preview.manifest.name, "claude-ext");
    assert_eq!(
        claude_preview.manifest.author.as_deref(),
        Some("Google <dev@example.com>")
    );
    assert_eq!(claude_preview.mcp_servers.len(), 1);
    assert_eq!(claude_preview.mcp_servers[0].transport, "http");
    assert_eq!(
        claude_preview.mcp_servers[0].url,
        "http://127.0.0.1:59997/mcp"
    );
    cancel_staging(&state, &claude_preview.staging_id).await;

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_plugin_dir_vars_and_lazy_idle_timeout_materialization() {
    let base = std::env::temp_dir().join(format!(
        "airlock_plugin_vars_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    fs::write(
        base.join("mcp.json"),
        r#"{
          "mcpServers": {
            "agent_reach": {
              "transport": "stdio",
              "command": "python",
              "args": ["${PLUGIN_DIR}/server/agent_reach_mcp.py"],
              "lazy": true,
              "idle_timeout_secs": 300,
              "env": {
                "ROOT_COPY": "${CLAUDE_PLUGIN_ROOT}",
                "GROQ_API_KEY": "${SECRET:GROQ_API_KEY}"
              }
            }
          }
        }"#,
    )
    .unwrap();

    let record = InstalledPluginRecord {
        id: "plg_agent_reach_test".to_string(),
        name: "agent-reach".to_string(),
        version: "0.1.0".to_string(),
        description: "test".to_string(),
        source: "local".to_string(),
        install_dir: clean_path_string(&base),
        enabled: true,
        trusted: true,
        manifest_sha256: "abc".to_string(),
        mcp_server_ids: vec!["plg_agent_reach_test::agent_reach".to_string()],
        required_secrets: vec!["GROQ_API_KEY".to_string()],
        installed_at: "2026-11-30 00:00:00".to_string(),
        ..Default::default()
    };

    let mut secrets = HashMap::new();
    secrets.insert("GROQ_API_KEY".to_string(), "gsk_test_123".to_string());
    let mut used_ns = HashSet::new();
    let configs = materialize_plugin_mcp_configs(&record, Some(&secrets), &mut used_ns);

    assert_eq!(configs.len(), 1);
    let cfg = &configs[0];
    assert!(cfg.lazy);
    assert_eq!(cfg.idle_timeout_secs, 300);
    let expected_dir = clean_path_string(&base);
    let expected_trimmed = expected_dir.trim_end_matches(['/', '\\']);
    assert_eq!(
        cfg.args,
        vec![format!("{expected_trimmed}/server/agent_reach_mcp.py")]
    );
    assert_eq!(
        cfg.env.get("ROOT_COPY").map(String::as_str),
        Some(expected_trimmed)
    );
    assert_eq!(
        cfg.env.get("GROQ_API_KEY").map(String::as_str),
        Some("gsk_test_123")
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_copy_plugin_tree_skips_python_venv_and_caches() {
    let base = std::env::temp_dir().join(format!(
        "airlock_plugin_copy_skip_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    let src = base.join("src");
    let dst = base.join("dst");
    fs::create_dir_all(src.join("server/__pycache__")).unwrap();
    fs::create_dir_all(src.join(".venv/Lib")).unwrap();
    fs::create_dir_all(src.join("venv/bin")).unwrap();
    fs::create_dir_all(src.join(".pytest_cache")).unwrap();
    fs::create_dir_all(src.join("node_modules/pkg")).unwrap();
    fs::write(src.join("server/ok.py"), "print('ok')\n").unwrap();
    fs::write(src.join("server/__pycache__/ok.cpython-312.pyc"), "bin").unwrap();
    fs::write(src.join(".venv/Lib/site.py"), "venv").unwrap();
    fs::write(src.join("venv/bin/python"), "venv").unwrap();
    fs::write(src.join(".pytest_cache/README.md"), "cache").unwrap();
    fs::write(src.join("node_modules/pkg/index.js"), "js").unwrap();

    let canon_src = fs::canonicalize(&src).unwrap();
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    copy_plugin_tree_recursive(&canon_src, &canon_src, &dst, &mut file_count, &mut total_bytes)
        .unwrap();

    assert_eq!(file_count, 1);
    assert!(dst.join("server/ok.py").is_file());
    assert!(!dst.join(".venv").exists());
    assert!(!dst.join("venv").exists());
    assert!(!dst.join("server/__pycache__").exists());
    assert!(!dst.join(".pytest_cache").exists());
    assert!(!dst.join("node_modules").exists());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_installed_plugin_record_backward_compat_deserialization() {
    let legacy_json = r#"{
        "id": "plg_legacy_123456",
        "name": "LegacyPack",
        "version": "1.0.0",
        "description": "Old format record",
        "source": "local:/tmp/legacy",
        "install_dir": "/tmp/plugins/plg_legacy_123456",
        "enabled": true,
        "trusted": true,
        "manifest_sha256": "deadbeef",
        "mcp_server_ids": ["plg_legacy_123456::srv"],
        "required_secrets": ["API_KEY"],
        "installed_at": "2026-11-01 10:00:00"
    }"#;

    let rec: InstalledPluginRecord =
        serde_json::from_str(legacy_json).expect("legacy InstalledPluginRecord must deserialize");
    assert_eq!(rec.id, "plg_legacy_123456");
    assert!(rec.source_kind.is_empty());
    assert!(rec.source_ref.is_none());
    assert!(rec.selected_skills.is_empty());
    assert!(rec.selected_mcp_servers.is_empty());
    assert!(rec.owned_files.is_empty());
    assert!(rec.last_scan_severity.is_none());
    assert!(rec.last_scan_hash.is_none());
    assert!(rec.tool_schema_hashes.is_empty());
}

#[tokio::test]
async fn test_selective_skill_and_mcp_install_disables_unselected_skills() {
    let base = std::env::temp_dir().join(format!(
        "airlock_plugin_selective_install_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("multi_plugin");
    fs::create_dir_all(pkg_dir.join("skills/alpha-skill")).unwrap();
    fs::create_dir_all(pkg_dir.join("skills/beta-skill")).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{"name":"MultiPack","version":"1.0.0","description":"Selective test"}"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("mcp.json"),
        r#"{
          "mcpServers": {
            "srv_a": {"transport": "http", "url": "https://127.0.0.1:59991/mcp"},
            "srv_b": {"transport": "http", "url": "https://127.0.0.1:59992/mcp"}
          }
        }"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("skills/alpha-skill/SKILL.md"),
        "---\nname: alpha-skill\ndescription: Alpha skill\n---\nAlpha body",
    )
    .unwrap();
    fs::write(
        pkg_dir.join("skills/beta-skill/SKILL.md"),
        "---\nname: beta-skill\ndescription: Beta skill\n---\nBeta body",
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(preview.skills.len(), 2);
    assert_eq!(preview.mcp_servers.len(), 2);

    let record = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        Some(vec!["alpha-skill".to_string()]),
        Some(vec!["srv_a".to_string()]),
        false,
    )
    .await
    .unwrap();

    // Both skill files copied to managed dir, owned_files populated
    let install_dir = PathBuf::from(&record.install_dir);
    assert!(install_dir.join("skills/alpha-skill/SKILL.md").is_file());
    assert!(install_dir.join("skills/beta-skill/SKILL.md").is_file());
    assert!(!record.owned_files.is_empty());
    assert_eq!(record.source_kind, "local_dir");

    // Unselected skill added to disabled_skills
    let cfg = state.config.read().await;
    assert!(cfg.disabled_skills.iter().any(|s| s == "beta-skill"));
    assert!(!cfg.disabled_skills.iter().any(|s| s == "alpha-skill"));
    drop(cfg);

    // Only selected MCP server registered & materialized
    assert_eq!(record.mcp_server_ids, vec![format!("{}::srv_a", record.id)]);
    assert_eq!(record.selected_mcp_servers, vec!["srv_a".to_string()]);
    let mut enabled_rec = record.clone();
    enabled_rec.enabled = true;
    let mut used_ns = HashSet::new();
    let materialized = materialize_plugin_mcp_configs(&enabled_rec, None, &mut used_ns);
    assert_eq!(materialized.len(), 1);
    assert_eq!(materialized[0].id, format!("{}::srv_a", record.id));

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_owned_file_uninstall_preserves_untracked_user_files() {
    let base = std::env::temp_dir().join(format!(
        "airlock_plugin_owned_uninstall_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("owned_plugin");
    fs::create_dir_all(pkg_dir.join("skills/clean-skill")).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{"name":"OwnedPack","version":"1.0.0","description":"Owned files test"}"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("skills/clean-skill/SKILL.md"),
        "---\nname: clean-skill\ndescription: Clean skill\n---\nBody",
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    let record = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    assert!(!record.owned_files.is_empty());

    let install_dir = PathBuf::from(&record.install_dir);
    let user_note = install_dir.join("user_custom_notes.txt");
    fs::write(&user_note, "keep me safe").unwrap();

    uninstall_plugin(&state, &record.id).await.unwrap();

    assert!(!install_dir.join("plugin.json").exists());
    assert!(!install_dir.join("skills/clean-skill/SKILL.md").exists());
    assert!(!install_dir.join(".airlock-meta.json").exists());
    assert!(user_note.is_file(), "untracked user file must not be deleted by uninstall");

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_plugin_doctor_detects_file_drift_and_missing_secrets() {
    let base = std::env::temp_dir().join(format!(
        "airlock_plugin_doctor_drift_test_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("doctor_plugin");
    fs::create_dir_all(pkg_dir.join("skills/doc-skill")).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{"name":"DoctorPack","version":"1.0.0","description":"Doctor test"}"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("mcp.json"),
        r#"{
          "mcpServers": {
            "api": {
              "transport": "http",
              "url": "https://127.0.0.1:59993/mcp",
              "headers": {
                "Authorization": "Bearer ${SECRET:DOCTOR_TOKEN}"
              }
            }
          }
        }"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("skills/doc-skill/SKILL.md"),
        "---\nname: doc-skill\ndescription: Doc skill\n---\nOriginal body",
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    let record = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();

    let install_dir = PathBuf::from(&record.install_dir);
    // Tamper with an owned file and add an untracked file
    fs::write(
        install_dir.join("skills/doc-skill/SKILL.md"),
        "---\nname: doc-skill\ndescription: Doc skill\n---\nTampered body",
    )
    .unwrap();
    fs::write(install_dir.join("stray.txt"), "untracked").unwrap();

    let report = run_plugin_doctor(&state, Some(&record.id)).await.unwrap();
    assert_eq!(report.checked_plugins, 1);
    assert_eq!(report.healthy_plugins, 0);
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.category == "file_drift" && i.message.contains("dimodifikasi")),
        "expected modified file_drift issue"
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.category == "file_drift" && i.message.contains("untracked")),
        "expected untracked file_drift issue"
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.category == "missing_secret" && i.message.contains("DOCTOR_TOKEN")),
        "expected missing_secret issue"
    );

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_pack_policy_resolution_and_materialization() {
    let base = std::env::temp_dir().join("smart_mcp_pack_policy_test");
    let _ = fs::remove_dir_all(&base);
    let plg_dir = base.join("airlock-notebook");
    fs::create_dir_all(&plg_dir).unwrap();
    fs::write(
        plg_dir.join("plugin.json"),
        r#"{
          "name": "airlock-notebook",
          "version": "0.1.0",
          "pack": {
            "id": "notebook",
            "display_name": "NotebookAir",
            "builtin_allowlist": ["list_workspaces", "list_skills", "memory_ops"]
          }
        }"#,
    )
    .unwrap();
    fs::write(
        plg_dir.join("mcp.json"),
        r#"{
          "mcpServers": {
            "notebook": {
              "transport": "stdio",
              "command": "uv",
              "args": ["run", "python", "server.py"],
              "lazy": true
            }
          }
        }"#,
    )
    .unwrap();

    let record = InstalledPluginRecord {
        id: "plg_notebook_1".to_string(),
        name: "airlock-notebook".to_string(),
        version: "0.1.0".to_string(),
        description: "Notebook".to_string(),
        source: "local".to_string(),
        install_dir: clean_path_string(&plg_dir),
        enabled: true,
        trusted: true,
        manifest_sha256: "abc".to_string(),
        pack_id: Some("notebook".to_string()),
        pack_display_name: Some("NotebookAir".to_string()),
        pack_builtin_allowlist: vec![
            "list_workspaces".to_string(),
            "list_skills".to_string(),
            "memory_ops".to_string(),
        ],
        ..Default::default()
    };

    let mut used_ns = HashSet::new();
    let materialized = materialize_plugin_mcp_configs(&record, None, &mut used_ns);
    assert_eq!(materialized.len(), 1);
    assert_eq!(materialized[0].pack_id.as_deref(), Some("notebook"));

    let state = AppState::new(base.clone());
    state.config.write().await.installed_plugins.push(record);

    let nb_policy = resolve_pack_policy(&state, Some("Notebook")).await;
    assert_eq!(nb_policy.pack_id(), Some("notebook"));
    assert!(nb_policy.is_domain_scoped());
    assert!(nb_policy.allows_builtin("list_workspaces"));
    assert!(nb_policy.allows_builtin("memory_ops"));
    assert!(!nb_policy.allows_builtin("multi_surgical_edit"));
    assert!(nb_policy.allows_downstream(&materialized[0]));
    assert!(nb_policy.allows_downstream_tool(&materialized, "notebook__notebook_search"));
    assert!(!nb_policy.allows_downstream_tool(&materialized, "github__list_issues"));

    let code_policy = resolve_pack_policy(&state, Some("code")).await;
    assert_eq!(code_policy.pack_id(), Some("code"));
    assert!(!code_policy.is_domain_scoped());
    assert!(code_policy.allows_builtin("multi_surgical_edit"));
    assert!(!code_policy.allows_downstream(&materialized[0]));

    let unscoped = resolve_pack_policy(&state, None).await;
    assert_eq!(unscoped.pack_id(), None);
    assert!(unscoped.allows_builtin("multi_surgical_edit"));
    assert!(unscoped.allows_downstream(&materialized[0]));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_validate_plugin_id_segment_rejects_traversal() {
    assert!(validate_plugin_id_segment("../evil").is_err());
    assert!(validate_plugin_id_segment("a/b").is_err());
    assert!(validate_plugin_id_segment(r"a\b").is_err());
    assert!(validate_plugin_id_segment(".hidden").is_err());
    assert!(validate_plugin_id_segment("").is_err());
    assert!(validate_plugin_id_segment("plg_notebook_abc123").is_ok());
}

#[tokio::test]
async fn test_runtime_isolation_sync_disk_usage_pause_purge_and_uninstall() {
    let base = std::env::temp_dir().join("smart_mcp_runtime_lifecycle_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("pkg_notebook");
    let ws_dir = base.join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&pkg_dir).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let user_ws_file = ws_dir.join("thesis_notes.md");
    fs::write(&user_ws_file, "Keep thesis notes untouched").unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{
          "name": "airlock-notebook",
          "version": "0.2.0",
          "description": "NotebookAir runtime test",
          "pack": { "id": "notebook", "display_name": "NotebookAir" },
          "runtime": {
            "kind": "uv",
            "project_dir": ".",
            "python": "3.12",
            "cache_env_vars": ["HF_HOME", "FASTEMBED_CACHE_PATH", "DOCLING_SERVE_ARTIFACTS_PATH"],
            "extras": [
              { "id": "heavy-layout", "label": "Deep PDF Layout", "est_mb": 1800 },
              { "id": "zotero", "label": "Zotero Sync", "est_mb": 15 }
            ]
          },
          "ui": { "entry": "ui/index.html", "title": "NotebookAir" }
        }"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("mcp.json"),
        r#"{
          "mcpServers": {
            "notebook": {
              "transport": "stdio",
              "command": "uv",
              "args": ["run", "--project", "${PLUGIN_DIR}", "python", "${PLUGIN_DIR}/server.py"],
              "lazy": true
            }
          }
        }"#,
    )
    .unwrap();

    let state = Arc::new(AppState::new_persistent(
        ws_dir.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    ));

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    let rec = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    assert_eq!(rec.runtime_status, "not_provisioned");
    assert!(rec.runtime.is_some());
    assert!(rec.ui.is_some());

    // 1. Deterministic MCP materialization injects isolated env + --no-sync
    toggle_plugin(&state, &rec.id, true).await.unwrap();
    let cfgs = state.resolved_downstream_mcps().await;
    let nb_cfg = cfgs
        .iter()
        .find(|c| c.plugin_id.as_deref() == Some(rec.id.as_str()))
        .expect("expected materialized plugin MCP config");
    let expected_rt = state.plugin_runtime_dir(&rec.id).unwrap();
    let expected_venv = clean_path_string(&expected_rt.join(".venv"));
    let expected_cache = clean_path_string(&state.plugin_cache_dir(&rec.id).unwrap());
    assert_eq!(
        nb_cfg.env.get("UV_PROJECT_ENVIRONMENT").map(String::as_str),
        Some(expected_venv.as_str())
    );
    assert_eq!(
        nb_cfg.env.get("HF_HOME").map(String::as_str),
        Some(expected_cache.as_str())
    );
    assert_eq!(
        nb_cfg.env.get("FASTEMBED_CACHE_PATH").map(String::as_str),
        Some(expected_cache.as_str())
    );
    assert_eq!(
        nb_cfg
            .env
            .get("DOCLING_SERVE_ARTIFACTS_PATH")
            .map(String::as_str),
        Some(expected_cache.as_str())
    );
    assert_eq!(
        nb_cfg
            .env
            .get("HF_HUB_DISABLE_SYMLINKS_WARNING")
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(nb_cfg.args.first().map(String::as_str), Some("run"));
    assert_eq!(nb_cfg.args.get(1).map(String::as_str), Some("--no-sync"));

    // 2. build_uv_sync_spec validates extras & generates deterministic args
    assert!(build_uv_sync_spec(&state, &rec.id, vec!["; calc.exe".to_string()])
        .await
        .is_err());
    assert!(build_uv_sync_spec(&state, &rec.id, vec!["unknown-extra".to_string()])
        .await
        .is_err());
    let spec = build_uv_sync_spec(&state, &rec.id, vec!["zotero".to_string()])
        .await
        .unwrap();
    assert_eq!(spec.args[0], "sync");
    assert!(spec.args.contains(&"--python".to_string()));
    assert!(spec.args.contains(&"3.12".to_string()));
    assert!(spec.args.contains(&"--extra".to_string()));
    assert!(spec.args.contains(&"zotero".to_string()));

    // 3. Async sync populates isolated .venv & cache and reports disk usage
    let node_script = "const fs=require('fs'),p=require('path');\
fs.mkdirSync(process.env.UV_PROJECT_ENVIRONMENT,{recursive:true});\
fs.writeFileSync(path.join(process.env.UV_PROJECT_ENVIRONMENT,'marker.bin'),Buffer.alloc(1024));\
fs.writeFileSync(path.join(process.env.HF_HOME,'model.bin'),Buffer.alloc(2048));";
    let sync_res = sync_plugin_runtime_with_program(
        Arc::clone(&state),
        &rec.id,
        vec!["zotero".to_string()],
        "node",
        Some(vec!["-e".to_string(), node_script.to_string()]),
    )
    .await
    .unwrap();
    assert_eq!(sync_res.extras, vec!["zotero".to_string()]);

    let mut synced_status = String::new();
    for _ in 0..80 {
        let status_now = {
            let cfg = state.config.read().await;
            cfg.installed_plugins
                .iter()
                .find(|p| p.id == rec.id)
                .map(|p| p.runtime_status.clone())
                .unwrap_or_default()
        };
        if status_now == "ready" || status_now == "error" {
            synced_status = status_now;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(synced_status, "ready");

    let usage = get_plugin_disk_usage(&state, &rec.id).await.unwrap();
    assert_eq!(usage.runtime_bytes, 1024, "usage={usage:?}");
    assert_eq!(usage.cache_bytes, 2048, "usage={usage:?}");
    assert_eq!(usage.total_bytes, 3072);

    // 4. Pause (toggle_plugin false) preserves .venv & cache for fast resume
    toggle_plugin(&state, &rec.id, false).await.unwrap();
    assert!(expected_rt.join(".venv").is_dir());
    let paused_usage = get_plugin_disk_usage(&state, &rec.id).await.unwrap();
    assert_eq!(paused_usage, usage);

    // 5. True Purge deletes .venv & cache without touching user workspace files
    let after_purge = purge_plugin_runtime(&state, &rec.id, true).await.unwrap();
    assert_eq!(after_purge, PluginDiskUsage::default());
    assert!(!expected_rt.exists());
    assert!(!state.plugin_cache_dir(&rec.id).unwrap().exists());
    assert!(user_ws_file.is_file());
    {
        let cfg = state.config.read().await;
        let rec_after = cfg.installed_plugins.iter().find(|p| p.id == rec.id).unwrap();
        assert_eq!(rec_after.runtime_status, "not_provisioned");
        assert!(rec_after.enabled_extras.is_empty());
    }

    // 6. Uninstall with purge_runtime=true reclaims isolated dirs & plugin install dir
    let c_dir = state.plugin_cache_dir(&rec.id).unwrap();
    fs::create_dir_all(expected_rt.join(".venv")).unwrap();
    fs::create_dir_all(&c_dir).unwrap();
    fs::write(expected_rt.join(".venv").join("temp.txt"), "rt").unwrap();
    fs::write(c_dir.join("temp.bin"), "cache").unwrap();

    uninstall_plugin_with_options(&state, &rec.id, true)
        .await
        .unwrap();
    assert!(!expected_rt.exists());
    assert!(!c_dir.exists());
    assert!(!PathBuf::from(&rec.install_dir).exists());

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_pack_ui_protocol_serves_assets_and_blocks_traversal_symlinks_and_disabled() {
    let base = std::env::temp_dir().join("smart_mcp_pack_ui_protocol_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("pkg_pack_ui");
    let ui_dir = pkg_dir.join("ui");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&ui_dir).unwrap();

    let outside_secret = base.join("outside_secret.txt");
    fs::write(&outside_secret, "TOP_SECRET_OUTSIDE_SANDBOX").unwrap();
    fs::write(pkg_dir.join("secret.txt"), "PACKAGE_ROOT_SECRET").unwrap();
    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{
          "name": "pack-ui-probe",
          "version": "0.1.0",
          "description": "Pack UI protocol security probe",
          "ui": { "entry": "ui/index.html", "title": "UI Probe", "icon": "book-open", "nav_group": "apps" }
        }"#,
    )
    .unwrap();
    fs::write(
        ui_dir.join("index.html"),
        "<!doctype html><html><body>Probe</body></html>",
    )
    .unwrap();
    fs::write(ui_dir.join("app.js"), "console.log('pack ui ready');").unwrap();
    fs::write(ui_dir.join("styles.css"), "body { color: inherit; }").unwrap();

    let state = Arc::new(AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    ));

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    let rec = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();

    // Disabled plugin must be blocked with 403
    let disabled_err = resolve_pack_ui_asset(&state, &format!("airlock-pack://{}/", rec.id))
        .await
        .expect_err("disabled plugin UI must return 403");
    assert_eq!(disabled_err.status, 403);

    // Enable plugin and verify valid asset serving across platform URL forms
    toggle_plugin(&state, &rec.id, true).await.unwrap();

    let index_res = resolve_pack_ui_asset(&state, &format!("airlock-pack://{}/", rec.id))
        .await
        .unwrap();
    assert_eq!(index_res.content_type, "text/html; charset=utf-8");
    assert_eq!(index_res.csp, PACK_UI_CSP);
    assert!(index_res.csp.contains("connect-src 'none'"));
    assert_eq!(
        String::from_utf8(index_res.body).unwrap(),
        "<!doctype html><html><body>Probe</body></html>"
    );

    let js_res = resolve_pack_ui_asset(
        &state,
        &format!("http://airlock-pack.localhost/{}/app.js?v=1", rec.id),
    )
    .await
    .unwrap();
    assert_eq!(js_res.content_type, "application/javascript; charset=utf-8");
    assert_eq!(
        String::from_utf8(js_res.body).unwrap(),
        "console.log('pack ui ready');"
    );

    let css_res = resolve_pack_ui_asset(
        &state,
        &format!("airlock-pack://localhost/{}/styles.css", rec.id),
    )
    .await
    .unwrap();
    assert_eq!(css_res.content_type, "text/css; charset=utf-8");

    // Block path traversal & backslash escapes
    for bad_uri in [
        format!("airlock-pack://{}/../plugin.json", rec.id),
        format!("airlock-pack://{}/%2e%2e/secret.txt", rec.id),
        format!("airlock-pack://{}/..\\plugin.json", rec.id),
        format!("http://airlock-pack.localhost/{}/../../etc/passwd", rec.id),
        "airlock-pack://%2e%2e/secret.txt".to_string(),
        format!("https://evil.example/{}/index.html", rec.id),
    ] {
        let err = resolve_pack_ui_asset(&state, &bad_uri)
            .await
            .expect_err(&format!("expected 403 for {bad_uri}"));
        assert_eq!(err.status, 403, "unexpected status for {bad_uri}: {err:?}");
    }

    // Non-existent file returns 404
    let missing = resolve_pack_ui_asset(&state, &format!("airlock-pack://{}/missing.js", rec.id))
        .await
        .expect_err("expected 404 for missing asset");
    assert_eq!(missing.status, 404);

    // Symlink escape inside installed ui/ dir must return 403 when OS permits symlink creation
    let installed_escape = PathBuf::from(&rec.install_dir).join("ui").join("escape.txt");
    #[cfg(unix)]
    let symlink_res = std::os::unix::fs::symlink(&outside_secret, &installed_escape);
    #[cfg(windows)]
    let symlink_res = std::os::windows::fs::symlink_file(&outside_secret, &installed_escape);
    if symlink_res.is_ok() {
        let esc_err = resolve_pack_ui_asset(
            &state,
            &format!("airlock-pack://{}/escape.txt", rec.id),
        )
        .await
        .expect_err("symlink escaping UI root must be rejected with 403");
        assert_eq!(esc_err.status, 403);
    }

    // Verify summary includes ui_entry and ui_nav_group
    let summaries = build_plugin_summaries(
        std::slice::from_ref(&rec),
        &ProviderSecrets::default(),
        &[],
    );
    assert_eq!(summaries[0].ui_entry.as_deref(), Some("ui/index.html"));
    assert_eq!(summaries[0].ui_nav_group.as_deref(), Some("apps"));

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_resolve_pack_media_asset_serves_thumbs_and_files_and_blocks_escapes() {
    let base = std::env::temp_dir().join("smart_mcp_pack_media_route_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let src_dir = base.join("src_image_pack");
    fs::create_dir_all(src_dir.join("ui")).unwrap();
    fs::write(
        src_dir.join("plugin.json"),
        r#"{
            "name": "image-media-probe",
            "version": "1.0.0",
            "pack": { "id": "image", "display_name": "ImageAir" },
            "ui": { "entry": "ui/index.html", "title": "ImageAir" }
        }"#,
    )
    .unwrap();
    fs::write(src_dir.join("ui/index.html"), "<!doctype html><html></html>").unwrap();

    let ws_dir = base.join("studio_ws");
    fs::create_dir_all(ws_dir.join(".imageair/thumbs")).unwrap();
    fs::create_dir_all(ws_dir.join("sub")).unwrap();
    let webp_bytes = b"RIFF\x10\x00\x00\x00WEBPVP8 ";
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png";
    fs::write(ws_dir.join(".imageair/thumbs/abc123_256.webp"), webp_bytes).unwrap();
    fs::write(ws_dir.join(".imageair/index.db"), b"sqlite-secret").unwrap();
    fs::write(ws_dir.join("sub/photo.png"), png_bytes).unwrap();
    fs::write(ws_dir.join("notes.txt"), b"not an image").unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );
    let preview = inspect_plugin_source(&state, "local", src_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    let rec = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    toggle_plugin(&state, &rec.id, true).await.unwrap();

    let ws_state = add_pack_workspace(&state, "image", ws_dir.to_str().unwrap(), Some("Studio"))
        .await
        .unwrap();
    let ws_id = ws_state.active_id.expect("active workspace id");

    // 1. Cached thumbnail served directly with immutable cache header
    let thumb_res = resolve_pack_ui_asset(
        &state,
        &format!(
            "http://airlock-pack.localhost/{}/_media/{}/thumb/abc123_256.webp",
            rec.id, ws_id
        ),
    )
    .await
    .unwrap();
    assert_eq!(thumb_res.content_type, "image/webp");
    assert_eq!(thumb_res.cache_control, "public, max-age=31536000, immutable");
    assert_eq!(thumb_res.body, webp_bytes);

    // 2. Original file served directly
    let file_res = resolve_pack_ui_asset(
        &state,
        &format!(
            "http://airlock-pack.localhost/{}/_media/{}/file/sub/photo.png",
            rec.id, ws_id
        ),
    )
    .await
    .unwrap();
    assert_eq!(file_res.content_type, "image/png");
    assert_eq!(file_res.cache_control, "private, max-age=60");
    assert_eq!(file_res.body, png_bytes);

    // 3. Reject dot-folders, non-image extensions, traversal, and unregistered workspace IDs
    for bad_uri in [
        format!(
            "http://airlock-pack.localhost/{}/_media/{}/file/.imageair/index.db",
            rec.id, ws_id
        ),
        format!(
            "http://airlock-pack.localhost/{}/_media/{}/file/notes.txt",
            rec.id, ws_id
        ),
        format!(
            "http://airlock-pack.localhost/{}/_media/{}/thumb/../index.db",
            rec.id, ws_id
        ),
        format!(
            "http://airlock-pack.localhost/{}/_media/unregistered-ws/file/sub/photo.png",
            rec.id
        ),
    ] {
        let err = resolve_pack_ui_asset(&state, &bad_uri)
            .await
            .expect_err(&format!("expected 403 for {bad_uri}"));
        assert_eq!(err.status, 403, "unexpected status for {bad_uri}: {err:?}");
    }

    // 4. Missing thumb returns 404 (so UI triggers onerror cache-miss fallback)
    let miss = resolve_pack_ui_asset(
        &state,
        &format!(
            "http://airlock-pack.localhost/{}/_media/{}/thumb/missing_256.webp",
            rec.id, ws_id
        ),
    )
    .await
    .expect_err("expected 404 for uncached thumb");
    assert_eq!(miss.status, 404);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_invoke_pack_tool_enforces_namespace_pinning_and_blocks_builtins_and_cross_plugin() {
    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};

    async fn mock_mcp_handler(Json(payload): Json<Value>) -> Json<Value> {
        let id = payload.get("id").cloned().unwrap_or_else(|| json!(1));
        let method = payload.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2024-11-05",
                "serverInfo": { "name": "mock-alpha", "version": "0.1.0" },
                "capabilities": { "tools": {} }
            }),
            "tools/list" => json!({
                "tools": [
                    {
                        "name": "ping",
                        "description": "Read-only ping",
                        "inputSchema": { "type": "object", "properties": {} },
                        "annotations": { "readOnlyHint": true, "destructiveHint": false }
                    },
                    {
                        "name": "mutate",
                        "description": "Mutating tool",
                        "inputSchema": { "type": "object", "properties": {} },
                        "annotations": { "readOnlyHint": false, "destructiveHint": false }
                    }
                ]
            }),
            "tools/call" => {
                let tool = payload
                    .get("params")
                    .and_then(|p| p.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                json!({
                    "content": [{ "type": "text", "text": format!("pong-from-alpha:{tool}") }],
                    "isError": false
                })
            }
            _ => json!({}),
        };
        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().route("/mcp", post(mock_mcp_handler));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let base = std::env::temp_dir().join("smart_mcp_invoke_pack_tool_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_a = base.join("pkg_alpha");
    let pkg_b = base.join("pkg_beta");
    let ws_dir = base.join("workspace");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&pkg_a).unwrap();
    fs::create_dir_all(&pkg_b).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let mcp_url = format!("http://{addr}/mcp");
    fs::write(
        pkg_a.join("plugin.json"),
        r#"{"name":"AlphaPack","version":"0.1.0","description":"Alpha UI pack"}"#,
    )
    .unwrap();
    fs::write(
        pkg_a.join("mcp.json"),
        serde_json::json!({
            "mcpServers": {
                "alpha": { "transport": "http", "url": mcp_url }
            }
        })
        .to_string(),
    )
    .unwrap();

    fs::write(
        pkg_b.join("plugin.json"),
        r#"{"name":"BetaPack","version":"0.1.0","description":"Beta UI pack"}"#,
    )
    .unwrap();
    fs::write(
        pkg_b.join("mcp.json"),
        serde_json::json!({
            "mcpServers": {
                "beta": { "transport": "http", "url": mcp_url }
            }
        })
        .to_string(),
    )
    .unwrap();

    let state = Arc::new(AppState::new_persistent(
        ws_dir,
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    ));
    *state.guardrail_mode.write().await = "autonomous".to_string();
    state.config.write().await.guardrail_mode = "autonomous".to_string();

    let prev_a = inspect_plugin_source(&state, "local", pkg_a.to_str().unwrap(), None)
        .await
        .unwrap();
    let plg_a = confirm_install_plugin(&state, &prev_a.staging_id, true, HashMap::new(), None, None, false)
        .await
        .unwrap();

    let prev_b = inspect_plugin_source(&state, "local", pkg_b.to_str().unwrap(), None)
        .await
        .unwrap();
    let _plg_b = confirm_install_plugin(&state, &prev_b.staging_id, true, HashMap::new(), None, None, false)
        .await
        .unwrap();

    // Manual downstream server (plugin_id == None) must also be inaccessible from a Pack UI
    {
        let mut cfg = state.config.write().await;
        cfg.downstream_mcps.push(DownstreamMcpConfig {
            id: "manual_srv".to_string(),
            name: "Manual".to_string(),
            namespace: "manual_ns".to_string(),
            transport: "http".to_string(),
            url: mcp_url.clone(),
            bearer_token: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: HashMap::new(),
            headers: HashMap::new(),
            plugin_id: None,
            pack_id: None,
            enabled: true,
            tools_include: Vec::new(),
            tools_exclude: Vec::new(),
            eager_tools: Vec::new(),
            idle_timeout_secs: 60,
            lazy: false,
        });
    }

    // 1. Core built-ins must never be invocable from Pack UI
    assert!(invoke_pack_tool(&state, &plg_a.id, "run_command", json!({}), None)
        .await
        .is_err());
    assert!(invoke_pack_tool(&state, &plg_a.id, "write_file_jailed", json!({}), None)
        .await
        .is_err());

    // 2. Cross-plugin & manual downstream calls must be rejected
    assert!(invoke_pack_tool(&state, &plg_a.id, "beta__ping", json!({}), None)
        .await
        .is_err());
    assert!(invoke_pack_tool(&state, &plg_a.id, "manual_ns__ping", json!({}), None)
        .await
        .is_err());

    // 3. Owning plugin's namespaced tool succeeds
    let ok_res = invoke_pack_tool(&state, &plg_a.id, "alpha__ping", json!({"q": "ok"}), None)
        .await
        .unwrap();
    assert!(!ok_res.is_error, "unexpected error: {:?}", ok_res);
    assert!(ok_res.text.contains("pong-from-alpha:ping"));

    // 4. Guardrail enforcement applies: in read_only, alpha__ping works while alpha__mutate is blocked
    *state.guardrail_mode.write().await = "read_only".to_string();
    state.config.write().await.guardrail_mode = "read_only".to_string();

    let ro_ping = invoke_pack_tool(&state, &plg_a.id, "alpha__ping", json!({}), None)
        .await
        .unwrap();
    assert!(!ro_ping.is_error);

    let ro_mutate = invoke_pack_tool(&state, &plg_a.id, "alpha__mutate", json!({}), None)
        .await
        .unwrap();
    assert!(ro_mutate.is_error, "mutating tool must be blocked in read_only");

    // 5. Disabled plugin cannot invoke its own tools
    toggle_plugin(&state, &plg_a.id, false).await.unwrap();
    assert!(invoke_pack_tool(&state, &plg_a.id, "alpha__ping", json!({}), None)
        .await
        .is_err());

    server_task.abort();
    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_empty_venv_without_ready_marker_reports_not_provisioned_and_skips_premature_spawn() {
    let base = std::env::temp_dir().join("smart_mcp_empty_venv_sentinel_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("pkg_notebook_probe");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&pkg_dir).unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{
          "name": "probe-notebook",
          "version": "0.1.0",
          "description": "Probe notebook runtime sentinel",
          "pack": { "id": "notebook", "display_name": "NotebookAir" },
          "runtime": { "kind": "uv", "project_dir": ".", "python": "3.12" }
        }"#,
    )
    .unwrap();
    fs::write(
        pkg_dir.join("mcp.json"),
        r#"{
          "mcpServers": {
            "notebook": {
              "transport": "stdio",
              "command": "nonexistent_uv_must_not_be_spawned",
              "args": ["run", "--project", "${PLUGIN_DIR}", "python", "server.py"]
            }
          }
        }"#,
    )
    .unwrap();

    let state = Arc::new(AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    ));

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    let rec = confirm_install_plugin(
        &state,
        &preview.staging_id,
        true,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();

    // Simulate empty uv-created .venv WITHOUT .airlock-runtime-ready.json
    let rt_dir = state.plugin_runtime_dir(&rec.id).unwrap();
    fs::create_dir_all(rt_dir.join(".venv")).unwrap();

    assert!(!is_plugin_runtime_provisioned(
        &state.plugin_runtimes_root(),
        &rec.id
    ));

    let snap = state.snapshot().await;
    let plg_sum = snap.plugins.iter().find(|p| p.id == rec.id).unwrap();
    assert_eq!(plg_sum.runtime_status, "not_provisioned");

    let srv_sum = snap
        .downstream_mcps
        .iter()
        .find(|s| s.plugin_id.as_deref() == Some(rec.id.as_str()))
        .unwrap();
    assert_eq!(srv_sum.status, "needs_runtime");
    assert!(srv_sum
        .last_error
        .as_deref()
        .unwrap_or("")
        .contains("Setup Runtime"));

    // Calling a tool while unprovisioned must fail cleanly without spawning the command
    let call_out = state
        .mcp_hub
        .call_downstream_tool(&state, "Test", "notebook__ping", serde_json::json!({}))
        .await;
    assert!(call_out.is_error);
    assert!(call_out.text.contains("Setup Runtime"));

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_sync_writes_ready_marker_excluded_from_disk_usage() {
    let base = std::env::temp_dir().join("smart_mcp_sync_marker_disk_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("pkg_sync_marker");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&pkg_dir).unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{
          "name": "marker-probe",
          "version": "0.1.0",
          "description": "Marker disk usage test",
          "runtime": { "kind": "uv", "project_dir": ".", "python": "3.12" }
        }"#,
    )
    .unwrap();

    let state = Arc::new(AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    ));

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    let rec = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();

    let node_script = "const fs=require('fs'),p=require('path');\
fs.mkdirSync(process.env.UV_PROJECT_ENVIRONMENT,{recursive:true});\
fs.writeFileSync(path.join(process.env.UV_PROJECT_ENVIRONMENT,'pkg.bin'),Buffer.alloc(512));";
    sync_plugin_runtime_with_program(
        Arc::clone(&state),
        &rec.id,
        Vec::new(),
        "node",
        Some(vec!["-e".to_string(), node_script.to_string()]),
    )
    .await
    .unwrap();

    let mut synced_status = String::new();
    for _ in 0..80 {
        let status_now = {
            let cfg = state.config.read().await;
            cfg.installed_plugins
                .iter()
                .find(|p| p.id == rec.id)
                .map(|p| p.runtime_status.clone())
                .unwrap_or_default()
        };
        if status_now == "ready" || status_now == "error" {
            synced_status = status_now;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(synced_status, "ready");
    assert!(is_plugin_runtime_provisioned(
        &state.plugin_runtimes_root(),
        &rec.id
    ));

    let usage = get_plugin_disk_usage(&state, &rec.id).await.unwrap();
    assert_eq!(usage.runtime_bytes, 512, "marker file must not inflate runtime_bytes");

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_sync_bundled_plugin_ui_assets_refreshes_stale_ui_preserves_venv() {
    let base = std::env::temp_dir().join("smart_mcp_sync_bundled_ui_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let bundled_pkg = base.join("plugins").join("airlock-notebook");
    let bundled_ui = bundled_pkg.join("ui");
    let bundled_server = bundled_pkg.join("server");
    let bundled_skill = bundled_pkg.join("skills").join("demo");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&bundled_ui).unwrap();
    fs::create_dir_all(&bundled_server).unwrap();
    fs::create_dir_all(&bundled_skill).unwrap();

    fs::write(
        bundled_pkg.join("plugin.json"),
        r#"{
          "name": "airlock-notebook",
          "version": "0.2.0",
          "description": "Old bundled description",
          "ui": {
            "entry": "ui/index.html",
            "title": "NotebookAir",
            "icon": "book-open",
            "nav_group": "apps"
          }
        }"#,
    )
    .unwrap();
    fs::write(
        bundled_pkg.join("mcp.json"),
        r#"{"mcpServers":{"notebook":{"transport":"stdio","command":"uv","args":["run","python","server/app.py"],"env":{"TOKEN":"${SECRET:LEGACY_TOKEN}"}}}}"#,
    )
    .unwrap();
    fs::write(bundled_ui.join("index.html"), "<html>STALE_UI</html>").unwrap();
    fs::write(bundled_server.join("app.py"), "VERSION = 'stale'\n").unwrap();
    fs::write(
        bundled_skill.join("SKILL.md"),
        "---\nname: demo\ndescription: stale skill\n---\nOLD",
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let preview =
        inspect_plugin_source(&state, "local", bundled_pkg.to_str().unwrap(), None)
            .await
            .unwrap();
    let rec = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();

    let install_dir = PathBuf::from(&rec.install_dir);
    fs::create_dir_all(install_dir.join(".venv")).unwrap();
    fs::write(install_dir.join(".venv").join("marker.txt"), "keep-venv").unwrap();

    // Update bundled source UI, server, skill, mcp.json & manifest description without changing plugin version
    fs::write(
        bundled_pkg.join("plugin.json"),
        r#"{
          "name": "airlock-notebook",
          "version": "0.2.0",
          "description": "Academic corpus, grounded retrieval, and claim evidence ledger.",
          "ui": {
            "entry": "ui/index.html",
            "title": "NotebookAir",
            "icon": "book-open",
            "nav_group": "apps"
          }
        }"#,
    )
    .unwrap();
    fs::write(
        bundled_pkg.join("mcp.json"),
        r#"{"mcpServers":{"notebook":{"transport":"stdio","command":"uv","args":["run","--no-sync","python","server/app.py"]}}}"#,
    )
    .unwrap();
    fs::write(bundled_ui.join("index.html"), "<html>FRESH_UI_CONTENT</html>").unwrap();
    fs::write(bundled_server.join("app.py"), "VERSION = 'fresh'\n").unwrap();
    fs::write(
        bundled_skill.join("SKILL.md"),
        "---\nname: demo\ndescription: fresh skill\n---\nFRESH",
    )
    .unwrap();

    let synced = sync_bundled_plugin_ui_assets(&state).await;
    assert_eq!(synced, 1);

    let updated_html = fs::read_to_string(install_dir.join("ui").join("index.html")).unwrap();
    assert_eq!(updated_html, "<html>FRESH_UI_CONTENT</html>");
    assert_eq!(
        fs::read_to_string(install_dir.join("server").join("app.py")).unwrap(),
        "VERSION = 'fresh'\n"
    );
    assert!(
        fs::read_to_string(install_dir.join("skills").join("demo").join("SKILL.md"))
            .unwrap()
            .contains("FRESH")
    );
    assert!(
        fs::read_to_string(install_dir.join("mcp.json"))
            .unwrap()
            .contains("--no-sync")
    );
    assert_eq!(
        fs::read_to_string(install_dir.join(".venv").join("marker.txt")).unwrap(),
        "keep-venv"
    );

    let (cfg_desc, cfg_secrets) = {
        let cfg = state.config.read().await;
        cfg.installed_plugins
            .iter()
            .find(|p| p.id == rec.id)
            .map(|p| (p.description.clone(), p.required_secrets.clone()))
            .unwrap()
    };
    assert_eq!(
        cfg_desc,
        "Academic corpus, grounded retrieval, and claim evidence ledger."
    );
    assert!(
        cfg_secrets.is_empty(),
        "stale required_secrets should be cleared when removed from synced mcp.json"
    );

    // Second pass must be idempotent
    assert_eq!(sync_bundled_plugin_ui_assets(&state).await, 0);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn bundled_declarative_plugins_pass_inspect_and_security_scan() {
    let plugins_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins");
    let base = std::env::temp_dir().join("smart_mcp_bundled_declarative_plugins_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    fs::create_dir_all(&data_dir).unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    for slug in ["codebase-memory", "greenci", "scrapling"] {
        let pkg_dir = plugins_root.join(slug);
        assert!(
            pkg_dir.is_dir(),
            "Bundled plugin dir '{}' missing",
            pkg_dir.display()
        );

        let preview = inspect_plugin_source(
            &state,
            "local",
            pkg_dir.to_str().unwrap(),
            None,
        )
        .await
        .unwrap_or_else(|e| panic!("inspect_plugin_source failed for {slug}: {e}"));

        assert_eq!(preview.manifest.name, slug);
        assert_eq!(preview.mcp_servers.len(), 1, "{slug} must expose 1 stdio MCP server");
        assert_eq!(preview.skills.len(), 1, "{slug} must bundle 1 SKILL.md");
        assert_eq!(preview.skills[0].name, slug);

        if slug == "scrapling" {
            assert!(
                preview.required_secrets.iter().any(|s| s == "HTTPS_PROXY"),
                "scrapling should declare HTTPS_PROXY secret placeholder"
            );
        }

        let scan = preview
            .security_scan
            .expect("inspect_plugin_source must produce a security_scan report");
        assert!(
            scan.max_severity < ScanSeverity::High,
            "bundled plugin {slug} unexpected scan severity: {:?}",
            scan.max_severity
        );
        assert!(
            !matches!(
                evaluate_install_policy(&scan, false),
                InstallPolicyDecision::Blocked { .. }
            ),
            "bundled plugin {slug} must not be blocked by security gate"
        );

        cancel_staging(&state, &preview.staging_id).await;
    }

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_plugin_doctor_detects_missing_uv_runtime() {
    let base = std::env::temp_dir().join("smart_mcp_doctor_missing_uv_runtime_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let pkg_dir = base.join("pkg_uv_doctor");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&pkg_dir).unwrap();

    fs::write(
        pkg_dir.join("plugin.json"),
        r#"{
          "name": "doctor-uv-probe",
          "version": "0.1.0",
          "description": "Doctor uv runtime readiness check",
          "runtime": { "kind": "uv", "project_dir": ".", "python": "3.12" }
        }"#,
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let preview = inspect_plugin_source(&state, "local", pkg_dir.to_str().unwrap(), None)
        .await
        .unwrap();
    let rec = confirm_install_plugin(
        &state,
        &preview.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();

    let missing_report = run_plugin_doctor(&state, Some(&rec.id)).await.unwrap();
    assert_eq!(missing_report.checked_plugins, 1);
    assert_eq!(missing_report.healthy_plugins, 0);
    assert!(
        missing_report
            .issues
            .iter()
            .any(|i| i.category == "missing_runtime" && i.severity == ScanSeverity::High),
        "expected missing_runtime high-severity issue before Setup Runtime"
    );

    let rt_dir = state.plugin_runtime_dir(&rec.id).unwrap();
    fs::create_dir_all(rt_dir.join(".venv")).unwrap();
    fs::write(
        rt_dir.join(PLUGIN_RUNTIME_READY_MARKER),
        r#"{"plugin_id":"doctor-uv-probe"}"#,
    )
    .unwrap();

    let healthy_report = run_plugin_doctor(&state, Some(&rec.id)).await.unwrap();
    assert_eq!(healthy_report.checked_plugins, 1);
    assert_eq!(healthy_report.healthy_plugins, 1);
    assert!(
        healthy_report.issues.is_empty(),
        "expected zero doctor issues after uv runtime marker exists, got: {:?}",
        healthy_report.issues
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn semver_parser_and_compatibility_gate_checks_versions_and_pack_api() {
    assert_eq!(parse_semver_triplet("1.0.0"), Some((1, 0, 0)));
    assert_eq!(parse_semver_triplet("v1.2.3"), Some((1, 2, 3)));
    assert_eq!(parse_semver_triplet("1.4"), Some((1, 4, 0)));
    assert_eq!(parse_semver_triplet("2.1.0-beta.1+build.7"), Some((2, 1, 0)));
    assert_eq!(parse_semver_triplet(""), None);
    assert_eq!(parse_semver_triplet("1.2.3.4"), None);
    assert_eq!(parse_semver_triplet("abc"), None);

    // No compatibility block => compatible
    let none_ok = check_plugin_compatibility(None, "1.0.0", CURRENT_PACK_API_VERSION);
    assert!(none_ok.compatible);
    assert!(none_ok.reasons.is_empty());

    // Equal host version & supported Pack API => compatible
    let eq_compat = PluginCompatibility {
        min_airlock_version: Some("1.0.0".to_string()),
        pack_api_version: Some(1),
    };
    assert!(check_plugin_compatibility(Some(&eq_compat), "1.0.0", 1).compatible);

    // Older host version => incompatible
    let newer_req = PluginCompatibility {
        min_airlock_version: Some("1.2.0".to_string()),
        pack_api_version: Some(1),
    };
    let older_res = check_plugin_compatibility(Some(&newer_req), "1.0.5", 1);
    assert!(!older_res.compatible);
    assert!(older_res
        .reasons
        .iter()
        .any(|r| r.contains("Requires Airlock >= 1.2.0")));

    // Newer host version => compatible
    assert!(check_plugin_compatibility(Some(&newer_req), "1.2.1", 1).compatible);
    assert!(check_plugin_compatibility(Some(&newer_req), "2.0.0", 1).compatible);

    // Unsupported Pack API version => incompatible
    let future_api = PluginCompatibility {
        min_airlock_version: Some("1.0.0".to_string()),
        pack_api_version: Some(2),
    };
    let api_res = check_plugin_compatibility(Some(&future_api), "1.0.0", 1);
    assert!(!api_res.compatible);
    assert!(api_res
        .reasons
        .iter()
        .any(|r| r.contains("Requires Pack API v2")));

    // Invalid SemVer => incompatible
    let bad_ver = PluginCompatibility {
        min_airlock_version: Some("not-a-semver".to_string()),
        pack_api_version: None,
    };
    assert!(!check_plugin_compatibility(Some(&bad_ver), "1.0.0", 1).compatible);
}

#[test]
fn config_and_installed_plugin_record_backward_compat_deserialization() {
    let legacy_record_json = r#"{
        "id": "plg_legacy_1",
        "name": "legacy-plugin",
        "version": "0.1.0",
        "description": "Legacy plugin without vault metadata",
        "source": "git:https://github.com/example/legacy.git",
        "install_dir": "D:/plugins/legacy",
        "enabled": true,
        "trusted": true,
        "manifest_sha256": "deadbeef"
    }"#;

    let rec: InstalledPluginRecord = serde_json::from_str(legacy_record_json).unwrap();
    assert_eq!(rec.id, "plg_legacy_1");
    assert_eq!(rec.source_subdir, None);
    assert_eq!(rec.vault_id, None);
    assert_eq!(rec.vault_entry_id, None);
    assert_eq!(rec.pinned_tag, None);
    assert_eq!(rec.update_policy, "notify");
    assert_eq!(rec.dev_override_path, None);

    let legacy_cfg: crate::config::AppConfig = serde_json::from_str("{}").unwrap();
    assert!(legacy_cfg.vault_sources.is_empty());

    let vault_cfg: VaultSourceConfig = serde_json::from_str(
        r#"{
            "id": "airlock-official",
            "display_name": "Airlock Official Vault",
            "registry_url": "https://raw.githubusercontent.com/example/airlock-vault/main/registry.json"
        }"#,
    )
    .unwrap();
    assert!(vault_cfg.enabled);
    assert_eq!(vault_cfg.last_etag, None);
    assert_eq!(vault_cfg.last_checked_at, None);
}

#[test]
fn plugin_manifest_parses_compatibility_section_and_policy_normalization() {
    let manifest: PluginManifest = serde_json::from_str(
        r#"{
            "name": "airlock-image",
            "version": "0.2.0",
            "description": "ImageAir",
            "compatibility": {
                "min_airlock_version": "1.0.0",
                "pack_api_version": 1
            }
        }"#,
    )
    .unwrap();
    let compat = manifest.compatibility.as_ref().expect("compatibility parsed");
    assert_eq!(compat.min_airlock_version.as_deref(), Some("1.0.0"));
    assert_eq!(compat.pack_api_version, Some(1));
    assert!(
        check_plugin_compatibility(
            manifest.compatibility.as_ref(),
            CURRENT_AIRLOCK_VERSION,
            CURRENT_PACK_API_VERSION
        )
        .compatible
    );

    assert_eq!(normalize_update_policy("AUTO"), "auto");
    assert_eq!(normalize_update_policy("manual"), "manual");
    assert_eq!(normalize_update_policy("notify"), "notify");
    assert_eq!(normalize_update_policy("unknown"), "notify");
}

#[test]
fn vault_registry_validation_and_commit_sha_verification() {
    let valid_sha = "0123456789abcdef0123456789abcdef01234567";
    let valid_json = format!(
        r#"{{
            "schema_version": 1,
            "vault_id": "airlock-official",
            "display_name": "Airlock Official Vault",
            "entries": [
                {{
                    "id": "airlock-image",
                    "kind": "pack",
                    "maintainer_tier": "first-party",
                    "name": "ImageAir",
                    "description": "Visual asset library",
                    "source": {{
                        "type": "git",
                        "repo_url": "https://github.com/secondbest002/airlock-image.git",
                        "subdir": null,
                        "git_tag": "v0.1.0",
                        "commit_sha": "{valid_sha}"
                    }},
                    "compatibility": {{
                        "min_airlock_version": "1.0.0",
                        "pack_api_version": 1
                    }},
                    "update_policy_default": "notify"
                }}
            ]
        }}"#
    );
    let parsed = parse_and_validate_vault_registry(&valid_json).unwrap();
    assert_eq!(parsed.vault_id, "airlock-official");
    assert_eq!(parsed.entries.len(), 1);

    // Unsupported schema version rejected
    let bad_schema = valid_json.replace("\"schema_version\": 1", "\"schema_version\": 99");
    assert!(parse_and_validate_vault_registry(&bad_schema).is_err());

    // Invalid commit SHA rejected
    let bad_sha = valid_json.replace(valid_sha, "short-sha");
    assert!(parse_and_validate_vault_registry(&bad_sha).is_err());

    // Duplicate entry ID rejected
    let dup_json = format!(
        r#"{{
            "schema_version": 1,
            "vault_id": "airlock-official",
            "entries": [
                {{
                    "id": "dup-pack",
                    "kind": "skill-pack",
                    "name": "A",
                    "source": {{ "repo_url": "https://github.com/a/b.git", "git_tag": "v1.0.0", "commit_sha": "{valid_sha}" }}
                }},
                {{
                    "id": "dup-pack",
                    "kind": "skill-pack",
                    "name": "B",
                    "source": {{ "repo_url": "https://github.com/a/b.git", "git_tag": "v1.0.0", "commit_sha": "{valid_sha}" }}
                }}
            ]
        }}"#
    );
    assert!(parse_and_validate_vault_registry(&dup_json).is_err());

    // SHA verification helper
    assert!(verify_expected_commit_sha(None, None).is_ok());
    assert!(verify_expected_commit_sha(Some(valid_sha), Some(&valid_sha.to_uppercase())).is_ok());
    assert!(verify_expected_commit_sha(
        Some(valid_sha),
        Some("ffffffffffffffffffffffffffffffffffffffff")
    )
    .is_err());
    assert!(verify_expected_commit_sha(Some(valid_sha), None).is_err());
    assert!(validate_git_ref_name("v0.1.0").is_ok());
    assert!(validate_git_ref_name("--upload-pack=evil").is_err());
}

#[tokio::test]
async fn vault_http_etag_304_and_offline_cache_fallback() {
    use axum::extract::State as AxumState;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use std::sync::Arc;

    let valid_sha = "abcdef0123456789abcdef0123456789abcdef01";
    let body = Arc::new(format!(
        r#"{{
            "schema_version": 1,
            "vault_id": "test-vault",
            "display_name": "Test Vault",
            "entries": [
                {{
                    "id": "skills-core",
                    "kind": "skill-pack",
                    "maintainer_tier": "first-party",
                    "name": "Core Skills",
                    "source": {{
                        "type": "git",
                        "repo_url": "https://github.com/example/airlock-vault.git",
                        "subdir": "packs/skills-core",
                        "git_tag": "v1.0.0",
                        "commit_sha": "{valid_sha}"
                    }},
                    "update_policy_default": "auto"
                }}
            ]
        }}"#
    ));

    let app = Router::new()
        .route(
            "/registry.json",
            get(
                |AxumState(payload): AxumState<Arc<String>>, headers: HeaderMap| async move {
                    if headers
                        .get("if-none-match")
                        .and_then(|v| v.to_str().ok())
                        == Some("\"etag-v1\"")
                    {
                        return (StatusCode::NOT_MODIFIED, HeaderMap::new(), String::new())
                            .into_response();
                    }
                    let mut resp_headers = HeaderMap::new();
                    resp_headers.insert("etag", "\"etag-v1\"".parse().unwrap());
                    (StatusCode::OK, resp_headers, (*payload).clone()).into_response()
                },
            ),
        )
        .with_state(body);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let base = std::env::temp_dir().join("smart_mcp_vault_etag_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    let url = format!("http://{addr}/registry.json");
    {
        let mut cfg = state.config.write().await;
        cfg.vault_sources.push(VaultSourceConfig {
            id: "test-vault".to_string(),
            display_name: "Test Vault".to_string(),
            registry_url: url.clone(),
            enabled: true,
            last_etag: None,
            last_checked_at: None,
        });
    }

    // 1. Initial fetch returns 200 OK, writes disk cache, and persists ETag
    let reg1 = refresh_vault_source(&state, "test-vault").await.unwrap();
    assert_eq!(reg1.entries.len(), 1);
    {
        let cfg = state.config.read().await;
        assert_eq!(
            cfg.vault_sources[0].last_etag.as_deref(),
            Some("\"etag-v1\"")
        );
    }

    // 2. Second fetch sends If-None-Match -> 304 Not Modified -> serves from local cache
    let client = reqwest::Client::new();
    let outcome_304 = fetch_vault_registry_http(&client, &url, Some("\"etag-v1\""))
        .await
        .unwrap();
    assert_eq!(outcome_304, VaultFetchOutcome::NotModified);
    let reg2 = refresh_vault_source(&state, "test-vault").await.unwrap();
    assert_eq!(reg2, reg1);

    // 3. Shut down server -> refresh falls back to offline cache cleanly
    server_handle.abort();
    let reg_offline = refresh_vault_source(&state, "test-vault").await.unwrap();
    assert_eq!(reg_offline, reg1);

    // 4. Catalog view detects update_available and dev_override suppression
    let installed = vec![InstalledPluginRecord {
        id: "plg_skills_core".to_string(),
        name: "skills-core".to_string(),
        version: "1.0.0".to_string(),
        vault_entry_id: Some("skills-core".to_string()),
        source_ref: Some("1111111111111111111111111111111111111111".to_string()),
        pinned_tag: Some("v0.9.0".to_string()),
        ..Default::default()
    }];
    let views = build_vault_catalog_views("test-vault", &reg1, &installed, "1.0.0", 1);
    assert_eq!(views.len(), 1);
    assert!(views[0].update_available);
    assert!(views[0].compatibility_status.compatible);

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn subdir_and_vault_metadata_persist_and_incompatible_plugin_is_blocked() {
    let base = std::env::temp_dir().join("smart_mcp_subdir_compat_gate_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let repo_dir = base.join("monorepo");
    let sub_ok = repo_dir.join("packs/ok-pack");
    let sub_bad = repo_dir.join("packs/future-pack");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&sub_ok).unwrap();
    fs::create_dir_all(&sub_bad).unwrap();

    fs::write(
        sub_ok.join("plugin.json"),
        r#"{
            "name": "ok-pack",
            "version": "1.0.0",
            "description": "Compatible subdir pack",
            "compatibility": { "min_airlock_version": "1.0.0", "pack_api_version": 1 }
        }"#,
    )
    .unwrap();
    fs::write(
        sub_bad.join("plugin.json"),
        r#"{
            "name": "future-pack",
            "version": "2.0.0",
            "description": "Incompatible future pack",
            "compatibility": { "min_airlock_version": "99.0.0", "pack_api_version": 1 }
        }"#,
    )
    .unwrap();

    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );

    // 1. Compatible subdir pack persists source_subdir, vault_id, pinned_tag, update_policy
    let preview_ok = inspect_plugin_source_pinned(
        &state,
        "local",
        repo_dir.to_str().unwrap(),
        Some("packs/ok-pack"),
        PluginSourcePin {
            git_tag: Some("v1.0.0"),
            expected_commit_sha: None,
            vault_id: Some("airlock-official"),
            vault_entry_id: Some("ok-pack"),
            update_policy_default: Some("auto"),
        },
    )
    .await
    .unwrap();
    assert!(preview_ok.compatibility.compatible);
    assert_eq!(preview_ok.subdir.as_deref(), Some("packs/ok-pack"));

    let rec = confirm_install_plugin(
        &state,
        &preview_ok.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();
    assert_eq!(rec.source_subdir.as_deref(), Some("packs/ok-pack"));
    assert_eq!(rec.vault_id.as_deref(), Some("airlock-official"));
    assert_eq!(rec.vault_entry_id.as_deref(), Some("ok-pack"));
    assert_eq!(rec.pinned_tag.as_deref(), Some("v1.0.0"));
    assert_eq!(rec.update_policy, "auto");

    // 2. Incompatible pack is flagged in preview and blocked on confirm_install_plugin
    let preview_bad = inspect_plugin_source(
        &state,
        "local",
        repo_dir.to_str().unwrap(),
        Some("packs/future-pack"),
    )
    .await
    .unwrap();
    assert!(!preview_bad.compatibility.compatible);
    let err = confirm_install_plugin(
        &state,
        &preview_bad.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap_err();
    assert!(err.contains("tidak kompatibel"));

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_apply_plugin_update_atomic_swap_preserves_state_caches_and_deps_fingerprint() {
    use std::sync::Arc;

    let base = std::env::temp_dir().join("smart_mcp_vault_phase3_atomic_swap_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let src_v1 = base.join("src_v1");
    let src_v2 = base.join("src_v2");
    let ws_user_data = base.join("workspace").join(".notebookair");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(src_v1.join("skills").join("alpha")).unwrap();
    fs::create_dir_all(src_v1.join("skills").join("beta")).unwrap();
    fs::create_dir_all(src_v2.join("skills").join("alpha")).unwrap();
    fs::create_dir_all(src_v2.join("skills").join("beta")).unwrap();
    fs::create_dir_all(&ws_user_data).unwrap();

    fs::write(
        src_v1.join("plugin.json"),
        r#"{
            "name": "vault-swap-demo",
            "version": "1.0.0",
            "description": "v1",
            "runtime": { "kind": "uv", "project_dir": "." }
        }"#,
    )
    .unwrap();
    fs::write(src_v1.join("pyproject.toml"), "[project]\nname = \"demo\"\nversion = \"1.0.0\"\n")
        .unwrap();
    fs::write(
        src_v1.join("skills").join("alpha").join("SKILL.md"),
        "---\nname: alpha\ndescription: alpha v1\n---\nAlpha v1\n",
    )
    .unwrap();
    fs::write(
        src_v1.join("skills").join("beta").join("SKILL.md"),
        "---\nname: beta\ndescription: beta v1\n---\nBeta v1\n",
    )
    .unwrap();

    fs::write(
        src_v2.join("plugin.json"),
        r#"{
            "name": "vault-swap-demo",
            "version": "1.1.0",
            "description": "v1.1",
            "runtime": { "kind": "uv", "project_dir": "." }
        }"#,
    )
    .unwrap();
    fs::write(src_v2.join("pyproject.toml"), "[project]\nname = \"demo\"\nversion = \"1.0.0\"\n")
        .unwrap();
    fs::write(src_v2.join("marker_v2.txt"), "hello v2").unwrap();
    fs::write(
        src_v2.join("skills").join("alpha").join("SKILL.md"),
        "---\nname: alpha\ndescription: alpha v2\n---\nAlpha v2\n",
    )
    .unwrap();
    fs::write(
        src_v2.join("skills").join("beta").join("SKILL.md"),
        "---\nname: beta\ndescription: beta v2\n---\nBeta v2\n",
    )
    .unwrap();

    let state = Arc::new(AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    ));

    let preview_v1 = inspect_plugin_source_pinned(
        &state,
        "local",
        src_v1.to_str().unwrap(),
        None,
        PluginSourcePin {
            git_tag: Some("v1.0.0"),
            expected_commit_sha: None,
            vault_id: Some("airlock-official"),
            vault_entry_id: Some("vault-swap-demo"),
            update_policy_default: Some("notify"),
        },
    )
    .await
    .unwrap();

    let mut initial_secrets = HashMap::new();
    initial_secrets.insert("API_KEY".to_string(), "super-secret-token".to_string());
    let installed = confirm_install_plugin(
        &state,
        &preview_v1.staging_id,
        false,
        initial_secrets,
        Some(vec!["alpha".to_string()]),
        None,
        false,
    )
    .await
    .unwrap();

    // Simulate Zone 2 runtime cache + enabled_extras + Zone 3 workspace user data
    let cache_dir = state.plugin_cache_dir(&installed.id).unwrap();
    fs::create_dir_all(&cache_dir).unwrap();
    let model_cache_file = cache_dir.join("hf_weights.bin");
    fs::write(&model_cache_file, b"cached-model-weights").unwrap();
    let ledger_file = ws_user_data.join("ledger.sqlite");
    fs::write(&ledger_file, b"sqlite-user-data").unwrap();
    {
        let mut cfg = state.config.write().await;
        if let Some(rec) = cfg
            .installed_plugins
            .iter_mut()
            .find(|p| p.id == installed.id)
        {
            rec.enabled_extras = vec!["heavy-layout".to_string()];
            rec.runtime_status = "ready".to_string();
        }
    }

    // Fingerprint matches when pyproject.toml is unchanged, and changes when modified
    let fp1 = compute_runtime_deps_fingerprint(&src_v1, installed.runtime.as_ref());
    let fp2 = compute_runtime_deps_fingerprint(&src_v2, installed.runtime.as_ref());
    assert!(fp1.is_some());
    assert_eq!(fp1, fp2);

    // Stage and apply v1.1.0 update
    let preview_v2 = inspect_plugin_source_pinned(
        &state,
        "local",
        src_v2.to_str().unwrap(),
        None,
        PluginSourcePin {
            git_tag: Some("v1.1.0"),
            expected_commit_sha: None,
            vault_id: Some("airlock-official"),
            vault_entry_id: Some("vault-swap-demo"),
            update_policy_default: Some("notify"),
        },
    )
    .await
    .unwrap();

    let applied = apply_plugin_update(
        Arc::clone(&state),
        &installed.id,
        &preview_v2.staging_id,
        false,
    )
    .await
    .unwrap();

    assert_eq!(applied.previous_version, "1.0.0");
    assert_eq!(applied.next_version, "1.1.0");
    assert!(!applied.runtime_sync_triggered);
    assert_eq!(applied.plugin.selected_skills, vec!["alpha".to_string()]);
    assert_eq!(applied.plugin.enabled_extras, vec!["heavy-layout".to_string()]);
    assert_eq!(applied.plugin.vault_id.as_deref(), Some("airlock-official"));
    assert_eq!(applied.plugin.pinned_tag.as_deref(), Some("v1.1.0"));
    assert!(PathBuf::from(&applied.plugin.install_dir)
        .join("marker_v2.txt")
        .is_file());

    // Zone 2 runtime cache, Zone 3 workspace data, and DPAPI plugin secrets remain untouched
    assert_eq!(fs::read(&model_cache_file).unwrap(), b"cached-model-weights");
    assert_eq!(fs::read(&ledger_file).unwrap(), b"sqlite-user-data");
    {
        let secs = state.provider_secrets.read().await;
        assert_eq!(
            secs.plugin_secrets
                .get(&installed.id)
                .and_then(|m| m.get("API_KEY"))
                .map(String::as_str),
            Some("super-secret-token")
        );
    }

    // No lingering .rollback_ or .next_ sibling dirs
    let leftover: Vec<String> = fs::read_dir(state.plugins_dir())
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.contains(".rollback_") || n.contains(".next_"))
        .collect();
    assert!(leftover.is_empty());

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_apply_plugin_update_mid_update_failure_triggers_automatic_rollback() {
    use std::sync::Arc;

    let base = std::env::temp_dir().join("smart_mcp_vault_phase3_rollback_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    let src_v1 = base.join("src_v1");
    let src_v2 = base.join("src_v2");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&src_v1).unwrap();
    fs::create_dir_all(&src_v2).unwrap();

    fs::write(
        src_v1.join("plugin.json"),
        r#"{ "name": "rollback-demo", "version": "1.0.0", "description": "stable v1" }"#,
    )
    .unwrap();
    fs::write(src_v1.join("v1_only.txt"), "keep-me").unwrap();

    fs::write(
        src_v2.join("plugin.json"),
        r#"{ "name": "rollback-demo", "version": "2.0.0", "description": "broken v2" }"#,
    )
    .unwrap();
    fs::write(src_v2.join("v2_only.txt"), "should-be-rolled-back").unwrap();

    let state = Arc::new(AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    ));

    let preview_v1 =
        inspect_plugin_source(&state, "local", src_v1.to_str().unwrap(), None)
            .await
            .unwrap();
    let installed = confirm_install_plugin(
        &state,
        &preview_v1.staging_id,
        false,
        HashMap::new(),
        None,
        None,
        false,
    )
    .await
    .unwrap();

    let preview_v2 =
        inspect_plugin_source(&state, "local", src_v2.to_str().unwrap(), None)
            .await
            .unwrap();

    // Inject deterministic post-swap healthcheck failure
    let err = super::install::apply_plugin_update_with_hook(
        Arc::clone(&state),
        &installed.id,
        &preview_v2.staging_id,
        false,
        Some(|_dir: &Path, _rec: &InstalledPluginRecord| {
            Err("simulated post-swap healthcheck failure".to_string())
        }),
    )
    .await
    .unwrap_err();
    assert!(err.contains("di-rollback otomatis"));
    assert!(err.contains("simulated post-swap healthcheck failure"));

    // Previous v1 files and InstalledPluginRecord must be fully restored
    let install_dir = PathBuf::from(&installed.install_dir);
    assert!(install_dir.join("v1_only.txt").is_file());
    assert!(!install_dir.join("v2_only.txt").exists());
    {
        let cfg = state.config.read().await;
        let rec = cfg
            .installed_plugins
            .iter()
            .find(|p| p.id == installed.id)
            .unwrap();
        assert_eq!(rec.version, "1.0.0");
    }

    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_resolve_effective_update_policy_and_skill_collision_detection() {
    let safe_entry = VaultRegistryEntry {
        id: "skills-core".to_string(),
        kind: "skill-pack".to_string(),
        maintainer_tier: "first-party".to_string(),
        name: "Core Skills".to_string(),
        description: String::new(),
        license: Some("MIT".to_string()),
        tags: Vec::new(),
        source: VaultEntrySource {
            source_type: "git".to_string(),
            repo_url: "https://github.com/example/airlock-vault.git".to_string(),
            subdir: Some("packs/skills-core".to_string()),
            git_tag: Some("v1.0.0".to_string()),
            commit_sha: Some("abcdef0123456789abcdef0123456789abcdef01".to_string()),
            archive_url: None,
            archive_sha256: None,
        },
        compatibility: None,
        update_policy_default: "auto".to_string(),
        est_disk_mb: None,
    };

    let skill_only_plugin = InstalledPluginRecord {
        id: "plg_skills_core".to_string(),
        update_policy: "auto".to_string(),
        ..Default::default()
    };
    assert_eq!(
        resolve_effective_update_policy(&skill_only_plugin, &safe_entry),
        "auto"
    );

    // Executable MCP server forces downgrade from auto -> notify
    let mcp_plugin = InstalledPluginRecord {
        id: "plg_mcp".to_string(),
        update_policy: "auto".to_string(),
        mcp_server_ids: vec!["plg_mcp::srv".to_string()],
        ..Default::default()
    };
    assert_eq!(
        resolve_effective_update_policy(&mcp_plugin, &safe_entry),
        "notify"
    );

    // dev_override_path always forces manual
    let dev_plugin = InstalledPluginRecord {
        id: "plg_dev".to_string(),
        update_policy: "auto".to_string(),
        dev_override_path: Some("D:/dev/my-pack".to_string()),
        ..Default::default()
    };
    assert_eq!(
        resolve_effective_update_policy(&dev_plugin, &safe_entry),
        "manual"
    );

    // Skill collision detection flags shadowed workspace skills
    let base = std::env::temp_dir().join("smart_mcp_vault_phase3_collision_test");
    let _ = fs::remove_dir_all(&base);
    let data_dir = base.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let state = AppState::new_persistent(
        base.clone(),
        data_dir.join("auth.json"),
        data_dir.join("config.json"),
    );
    {
        let mut skills = state.skills_cache.write().await;
        skills.push(crate::skills::SkillEntry {
            summary: crate::skills::SkillSummary {
                name: "shared-skill".to_string(),
                description: "workspace skill".to_string(),
                scope: crate::skills::SkillScope::Workspace,
                source_label: "workspace".to_string(),
                plugin_id: None,
                enabled: true,
                disable_model_invocation: false,
                dir_path: String::new(),
                resource_files: Vec::new(),
                allowed_tools: Vec::new(),
                catalog_tokens_est: 10,
                body_tokens_est: 20,
                parse_error: None,
            },
            canon_dir: base.clone(),
            plugin_root: None,
            body_md: String::new(),
            raw_md: String::new(),
        });
    }
    let collisions = detect_skill_collisions(
        &state,
        "plg_skills_core",
        &["shared-skill".to_string(), "unique-skill".to_string()],
    )
    .await;
    assert_eq!(collisions.len(), 1);
    assert_eq!(collisions[0].skill_name, "shared-skill");
    assert_eq!(collisions[0].shadowed_by_scope, "workspace");

    let _ = fs::remove_dir_all(&base);
}
