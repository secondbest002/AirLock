use super::install::copy_plugin_tree_recursive;
use super::manifest::*;
use crate::mcp_hub::sanitize_namespace;
use crate::plugin_scanner::compute_owned_file_hashes;
use crate::state::AppState;
use crate::workspace::clean_path_string;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const PACK_UI_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'none'; object-src 'none'; base-uri 'none';";
pub const PACK_MEDIA_CSP: &str = "default-src 'none'; style-src 'unsafe-inline';";
const MAX_PACK_UI_ASSET_BYTES: u64 = 10 * 1024 * 1024;
const MAX_PACK_THUMB_ASSET_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PACK_MEDIA_ASSET_BYTES: u64 = 50 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackUiAssetResponse {
    pub body: Vec<u8>,
    pub content_type: &'static str,
    pub csp: &'static str,
    pub cache_control: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackUiAssetError {
    pub status: u16,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PackToolCallResult {
    pub text: String,
    pub is_error: bool,
    pub content: Vec<serde_json::Value>,
}

fn percent_decode_strict(raw: &str) -> Result<String, PackUiAssetError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(PackUiAssetError {
                    status: 400,
                    message: "Percent-encoding tidak valid pada URI pack UI.".to_string(),
                });
            }
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            let (Some(hi), Some(lo)) = (hi, lo) else {
                return Err(PackUiAssetError {
                    status: 400,
                    message: "Karakter heksadesimal percent-encoding tidak valid.".to_string(),
                });
            };
            let decoded_byte = ((hi << 4) | lo) as u8;
            if decoded_byte == 0 {
                return Err(PackUiAssetError {
                    status: 403,
                    message: "Byte NUL ditolak pada path pack UI.".to_string(),
                });
            }
            out.push(decoded_byte);
            i += 3;
        } else {
            if bytes[i] == 0 {
                return Err(PackUiAssetError {
                    status: 403,
                    message: "Byte NUL ditolak pada path pack UI.".to_string(),
                });
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| PackUiAssetError {
        status: 400,
        message: "Encoding UTF-8 URI pack UI tidak valid.".to_string(),
    })
}

fn parse_pack_ui_uri(raw_uri: &str) -> Result<(String, String), PackUiAssetError> {
    let without_frag = raw_uri.split('#').next().unwrap_or("");
    let cleaned = without_frag.split('?').next().unwrap_or("").trim();
    if cleaned.is_empty() || cleaned.contains('\\') || cleaned.contains('\0') {
        return Err(PackUiAssetError {
            status: 403,
            message: "URI pack UI tidak valid atau mengandung karakter terlarang.".to_string(),
        });
    }

    let lower = cleaned.to_ascii_lowercase();
    let (raw_plugin_id, raw_rest) = if lower.starts_with("http://airlock-pack.localhost")
        || lower.starts_with("https://airlock-pack.localhost")
    {
        let prefix_len = if lower.starts_with("https://") {
            "https://airlock-pack.localhost".len()
        } else {
            "http://airlock-pack.localhost".len()
        };
        let after_host = &cleaned[prefix_len..];
        let trimmed_path = after_host.trim_start_matches('/');
        if after_host.is_empty() || !after_host.starts_with('/') || trimmed_path.is_empty() {
            return Err(PackUiAssetError {
                status: 404,
                message: "Plugin ID tidak disertakan pada URI pack UI.".to_string(),
            });
        }
        match trimmed_path.split_once('/') {
            Some((pid, rest)) => (pid, rest),
            None => (trimmed_path, ""),
        }
    } else if lower.starts_with("airlock-pack://") {
        let after_scheme = &cleaned["airlock-pack://".len()..];
        let (authority, rest_after_auth) = match after_scheme.split_once('/') {
            Some((auth, rest)) => (auth, rest),
            None => (after_scheme, ""),
        };
        if authority.eq_ignore_ascii_case("localhost") {
            let trimmed_path = rest_after_auth.trim_start_matches('/');
            if trimmed_path.is_empty() {
                return Err(PackUiAssetError {
                    status: 404,
                    message: "Plugin ID tidak disertakan pada URI pack UI.".to_string(),
                });
            }
            match trimmed_path.split_once('/') {
                Some((pid, rest)) => (pid, rest),
                None => (trimmed_path, ""),
            }
        } else {
            (authority, rest_after_auth)
        }
    } else {
        return Err(PackUiAssetError {
            status: 403,
            message: "Skema atau host URI pack UI tidak diizinkan.".to_string(),
        });
    };

    let decoded_plugin_id = percent_decode_strict(raw_plugin_id)?;
    let plugin_id = validate_plugin_id_segment(&decoded_plugin_id).map_err(|msg| PackUiAssetError {
        status: 403,
        message: msg,
    })?;

    let mut trimmed_rest = raw_rest.trim_start_matches('/');
    if trimmed_rest.ends_with('/') {
        trimmed_rest = trimmed_rest.trim_end_matches('/');
    }
    if trimmed_rest.is_empty() {
        return Ok((plugin_id, String::new()));
    }

    let mut clean_segments = Vec::new();
    for raw_seg in trimmed_rest.split('/') {
        let seg = percent_decode_strict(raw_seg)?;
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
            || seg.contains(':')
        {
            return Err(PackUiAssetError {
                status: 403,
                message: format!("Segmen path pack UI ditolak: '{seg}'"),
            });
        }
        clean_segments.push(seg);
    }

    Ok((plugin_id, clean_segments.join("/")))
}

fn mime_type_for_pack_asset(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn resolve_pack_ui_asset_sync(
    plugins_root: &Path,
    plugin: &InstalledPluginRecord,
    rel_path: &str,
) -> Result<PackUiAssetResponse, PackUiAssetError> {
    let ui_manifest = effective_plugin_ui(plugin).ok_or_else(|| PackUiAssetError {
        status: 404,
        message: format!("Plugin '{}' tidak menyediakan antarmuka UI.", plugin.name),
    })?;
    let entry_rel = ui_manifest.entry.trim();
    if entry_rel.is_empty() {
        return Err(PackUiAssetError {
            status: 404,
            message: "Manifest UI plugin tidak memiliki entry HTML.".to_string(),
        });
    }
    if entry_rel.contains('\\') || entry_rel.contains('\0') || entry_rel.contains(':') {
        return Err(PackUiAssetError {
            status: 403,
            message: "Entry UI plugin mengandung karakter terlarang.".to_string(),
        });
    }
    for comp in Path::new(entry_rel).components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(PackUiAssetError {
                status: 403,
                message: "Entry UI plugin tidak boleh keluar dari direktori plugin.".to_string(),
            });
        }
    }

    let canon_plugins_root = fs::canonicalize(plugins_root).map_err(|_| PackUiAssetError {
        status: 404,
        message: "Direktori plugins tidak ditemukan.".to_string(),
    })?;
    let canon_install = fs::canonicalize(&plugin.install_dir).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("Direktori instalasi plugin '{}' tidak ditemukan.", plugin.id),
    })?;
    if !canon_install.starts_with(&canon_plugins_root) || canon_install == canon_plugins_root {
        return Err(PackUiAssetError {
            status: 403,
            message: "Direktori plugin berada di luar root instalasi.".to_string(),
        });
    }

    let entry_candidate = canon_install.join(entry_rel);
    let canon_entry = fs::canonicalize(&entry_candidate).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("File entry UI plugin '{entry_rel}' tidak ditemukan."),
    })?;
    if !canon_entry.starts_with(&canon_install) {
        return Err(PackUiAssetError {
            status: 403,
            message: "Entry UI plugin berada di luar direktori instalasi.".to_string(),
        });
    }
    if !canon_entry.is_file() {
        return Err(PackUiAssetError {
            status: 404,
            message: "Entry UI plugin bukan file reguler.".to_string(),
        });
    }

    let canon_ui_root = canon_entry
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| PackUiAssetError {
            status: 403,
            message: "UI root plugin tidak valid.".to_string(),
        })?;
    if !canon_ui_root.starts_with(&canon_install) {
        return Err(PackUiAssetError {
            status: 403,
            message: "UI root plugin berada di luar direktori instalasi.".to_string(),
        });
    }

    let default_entry_file = canon_entry
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| PackUiAssetError {
            status: 404,
            message: "Nama file entry UI tidak valid.".to_string(),
        })?;

    let is_plugin_root = canon_ui_root == canon_install;
    let target_rel = if rel_path.is_empty() {
        default_entry_file
    } else {
        rel_path
    };

    if is_plugin_root {
        let forbidden_root_files = [
            "plugin.json",
            "mcp.json",
            "mcp_config.json",
            "gemini-extension.json",
        ];
        for seg in target_rel.split('/') {
            if seg.starts_with('.')
                || forbidden_root_files
                    .iter()
                    .any(|f| seg.eq_ignore_ascii_case(f))
            {
                return Err(PackUiAssetError {
                    status: 403,
                    message: "Akses langsung ke file konfigurasi plugin ditolak.".to_string(),
                });
            }
        }
    }

    let candidate = canon_ui_root.join(target_rel);
    if fs::symlink_metadata(&candidate).is_err() {
        return Err(PackUiAssetError {
            status: 404,
            message: format!("Aset UI plugin '{target_rel}' tidak ditemukan."),
        });
    }
    let canon_file = fs::canonicalize(&candidate).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("Aset UI plugin '{target_rel}' tidak dapat diakses."),
    })?;
    if !canon_file.starts_with(&canon_ui_root) {
        return Err(PackUiAssetError {
            status: 403,
            message: "Akses ditolak: path atau symlink keluar dari UI root plugin.".to_string(),
        });
    }
    let meta = fs::metadata(&canon_file).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("Metadata aset UI '{target_rel}' gagal dibaca."),
    })?;
    if !meta.is_file() {
        return Err(PackUiAssetError {
            status: 403,
            message: "Target aset UI bukan file reguler.".to_string(),
        });
    }
    if meta.len() > MAX_PACK_UI_ASSET_BYTES {
        return Err(PackUiAssetError {
            status: 413,
            message: "Ukuran aset UI melebihi batas 10 MB.".to_string(),
        });
    }

    let body = fs::read(&canon_file).map_err(|e| PackUiAssetError {
        status: 500,
        message: format!("Gagal membaca aset UI plugin: {e}"),
    })?;

    Ok(PackUiAssetResponse {
        body,
        content_type: mime_type_for_pack_asset(&canon_file),
        csp: PACK_UI_CSP,
        cache_control: "no-cache",
    })
}

fn is_allowed_pack_media_ext(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "ico" | "avif")
    )
}

fn resolve_pack_media_asset_sync(
    workspace_root: &Path,
    kind: &str,
    media_rel: &str,
) -> Result<PackUiAssetResponse, PackUiAssetError> {
    if media_rel.is_empty() {
        return Err(PackUiAssetError {
            status: 404,
            message: "Path media pack tidak boleh kosong.".to_string(),
        });
    }

    let canon_ws = fs::canonicalize(workspace_root).map_err(|_| PackUiAssetError {
        status: 404,
        message: "Direktori workspace pack tidak ditemukan.".to_string(),
    })?;

    let (canon_jail, candidate, max_bytes, cache_control) = match kind {
        "thumb" => {
            if media_rel.contains('/') || media_rel.starts_with('.') {
                return Err(PackUiAssetError {
                    status: 403,
                    message: "Nama file thumbnail pack tidak valid.".to_string(),
                });
            }
            let thumbs_dir = canon_ws.join(".imageair").join("thumbs");
            let canon_thumbs = fs::canonicalize(&thumbs_dir).map_err(|_| PackUiAssetError {
                status: 404,
                message: "Direktori cache thumbnail tidak ditemukan.".to_string(),
            })?;
            if !canon_thumbs.starts_with(&canon_ws) {
                return Err(PackUiAssetError {
                    status: 403,
                    message: "Direktori cache thumbnail keluar dari workspace.".to_string(),
                });
            }
            let cand = canon_thumbs.join(media_rel);
            (
                canon_thumbs,
                cand,
                MAX_PACK_THUMB_ASSET_BYTES,
                "public, max-age=31536000, immutable",
            )
        }
        "file" => {
            for seg in media_rel.split('/') {
                if seg.is_empty() || seg.starts_with('.') {
                    return Err(PackUiAssetError {
                        status: 403,
                        message: "Akses ke file/folder tersembunyi workspace ditolak.".to_string(),
                    });
                }
            }
            let cand = canon_ws.join(media_rel);
            (
                canon_ws.clone(),
                cand,
                MAX_PACK_MEDIA_ASSET_BYTES,
                "private, max-age=60",
            )
        }
        _ => {
            return Err(PackUiAssetError {
                status: 404,
                message: format!("Jenis route media pack tidak dikenal: '{kind}'."),
            });
        }
    };

    if !is_allowed_pack_media_ext(&candidate) {
        return Err(PackUiAssetError {
            status: 403,
            message: "Ekstensi file tidak diizinkan pada route media pack.".to_string(),
        });
    }

    if fs::symlink_metadata(&candidate).is_err() {
        return Err(PackUiAssetError {
            status: 404,
            message: format!("Media pack '{media_rel}' tidak ditemukan."),
        });
    }
    let canon_file = fs::canonicalize(&candidate).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("Media pack '{media_rel}' tidak dapat diakses."),
    })?;
    if !canon_file.starts_with(&canon_jail) {
        return Err(PackUiAssetError {
            status: 403,
            message: "Akses ditolak: path atau symlink keluar dari root media workspace.".to_string(),
        });
    }
    let meta = fs::metadata(&canon_file).map_err(|_| PackUiAssetError {
        status: 404,
        message: format!("Metadata media pack '{media_rel}' gagal dibaca."),
    })?;
    if !meta.is_file() {
        return Err(PackUiAssetError {
            status: 403,
            message: "Target media pack bukan file reguler.".to_string(),
        });
    }
    if meta.len() > max_bytes {
        return Err(PackUiAssetError {
            status: 413,
            message: "Ukuran file media pack melebihi batas yang diizinkan.".to_string(),
        });
    }

    let body = fs::read(&canon_file).map_err(|e| PackUiAssetError {
        status: 500,
        message: format!("Gagal membaca media pack: {e}"),
    })?;

    Ok(PackUiAssetResponse {
        body,
        content_type: mime_type_for_pack_asset(&canon_file),
        csp: PACK_MEDIA_CSP,
        cache_control,
    })
}

pub async fn resolve_pack_ui_asset(
    state: &AppState,
    raw_uri: &str,
) -> Result<PackUiAssetResponse, PackUiAssetError> {
    let (plugin_id, rel_path) = parse_pack_ui_uri(raw_uri)?;
    let plugin = {
        let cfg = state.config.read().await;
        cfg.installed_plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .cloned()
            .ok_or_else(|| PackUiAssetError {
                status: 404,
                message: format!("Plugin '{plugin_id}' tidak ditemukan."),
            })?
    };

    if !plugin.enabled || !plugin.trusted {
        return Err(PackUiAssetError {
            status: 403,
            message: "Plugin dinonaktifkan atau belum tepercaya.".to_string(),
        });
    }

    if let Some(after_media) = rel_path.strip_prefix("_media/") {
        let pack = effective_plugin_pack(&plugin).ok_or_else(|| PackUiAssetError {
            status: 403,
            message: "Plugin tidak terikat ke domain pack untuk akses media.".to_string(),
        })?;
        let mut parts = after_media.splitn(3, '/');
        let ws_id = parts.next().unwrap_or("");
        let kind = parts.next().unwrap_or("").to_string();
        let media_rel = parts.next().unwrap_or("").to_string();
        if ws_id.is_empty() || kind.is_empty() || media_rel.is_empty() {
            return Err(PackUiAssetError {
                status: 404,
                message: "Format URI media pack tidak lengkap.".to_string(),
            });
        }
        let ws_state = list_pack_workspaces(state, &pack.id)
            .await
            .map_err(|e| PackUiAssetError {
                status: 500,
                message: e,
            })?;
        let ws_entry = ws_state
            .workspaces
            .into_iter()
            .find(|w| w.id == ws_id)
            .ok_or_else(|| PackUiAssetError {
                status: 403,
                message: format!("Workspace '{ws_id}' tidak terdaftar untuk pack '{}'.", pack.id),
            })?;
        let ws_root = PathBuf::from(ws_entry.path);
        return tokio::task::spawn_blocking(move || {
            resolve_pack_media_asset_sync(&ws_root, &kind, &media_rel)
        })
        .await
        .map_err(|e| PackUiAssetError {
            status: 500,
            message: format!("Task resolver media pack gagal dijalankan: {e}"),
        })?;
    }

    let plugins_root = state.plugins_dir();
    tokio::task::spawn_blocking(move || resolve_pack_ui_asset_sync(&plugins_root, &plugin, &rel_path))
        .await
        .map_err(|e| PackUiAssetError {
            status: 500,
            message: format!("Task resolver aset UI gagal dijalankan: {e}"),
        })?
}

pub async fn invoke_pack_tool(
    state: &AppState,
    plugin_id: &str,
    tool_name: &str,
    args: serde_json::Value,
    workspace: Option<&str>,
) -> Result<PackToolCallResult, String> {
    let clean_plugin_id = validate_plugin_id_segment(plugin_id)?;
    let plugin = {
        let cfg = state.config.read().await;
        cfg.installed_plugins
            .iter()
            .find(|p| p.id == clean_plugin_id)
            .cloned()
            .ok_or_else(|| format!("Plugin '{clean_plugin_id}' tidak ditemukan."))?
    };
    if !plugin.enabled || !plugin.trusted {
        return Err(format!(
            "Plugin '{}' sedang nonaktif atau belum tepercaya.",
            plugin.name
        ));
    }

    let trimmed_tool = tool_name.trim();
    let Some((ns, raw_tool)) = trimmed_tool.split_once("__") else {
        return Err(format!(
            "Pack UI tidak diizinkan memanggil built-in tool atau nama tool tidak ber-namespace: '{trimmed_tool}'"
        ));
    };
    if ns.is_empty() || raw_tool.is_empty() {
        return Err(format!(
            "Format namespaced tool pack UI tidak valid: '{trimmed_tool}'"
        ));
    }

    let configs = state.resolved_downstream_mcps().await;
    let Some(cfg) = configs
        .iter()
        .find(|c| c.enabled && sanitize_namespace(&c.namespace) == ns)
    else {
        return Err(format!(
            "Server MCP untuk namespace '{ns}' tidak ditemukan atau nonaktif."
        ));
    };

    if cfg.plugin_id.as_deref() != Some(clean_plugin_id.as_str()) {
        return Err(format!(
            "Akses ditolak: tool '{trimmed_tool}' bukan milik plugin '{clean_plugin_id}'."
        ));
    }

    if !cfg.is_tool_allowed(raw_tool) {
        return Err(format!(
            "Tool '{trimmed_tool}' diblokir oleh filter manifest plugin."
        ));
    }

    let normalized_args = if args.is_null() {
        serde_json::json!({})
    } else if args.is_object() {
        args
    } else {
        return Err("Argumen tool harus berupa objek JSON.".to_string());
    };

    let out = state
        .mcp_hub
        .call_downstream_tool_for_workspace(
            state,
            &format!("PackUI:{clean_plugin_id}"),
            trimmed_tool,
            normalized_args,
            workspace,
        )
        .await;

    Ok(PackToolCallResult {
        content: out.to_mcp_content_json(),
        text: out.text,
        is_error: out.is_error,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackWorkspaceEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    #[serde(default = "default_true_pack_ws")]
    pub exists: bool,
}

fn default_true_pack_ws() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PackWorkspaceState {
    pub pack_id: String,
    pub active_id: Option<String>,
    pub workspaces: Vec<PackWorkspaceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredPackWorkspacesFile {
    #[serde(default)]
    packs: HashMap<String, PackWorkspaceState>,
}

fn pack_workspaces_file_path(state: &AppState) -> PathBuf {
    let base = state
        .data_dir
        .clone()
        .unwrap_or_else(crate::snapshots::default_data_dir);
    base.join("pack_workspaces.json")
}

fn load_pack_workspaces_file(path: &Path) -> StoredPackWorkspacesFile {
    let Ok(raw) = fs::read_to_string(path) else {
        return StoredPackWorkspacesFile::default();
    };
    serde_json::from_str::<StoredPackWorkspacesFile>(&raw).unwrap_or_default()
}

fn save_pack_workspaces_file(path: &Path, data: &StoredPackWorkspacesFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Gagal membuat folder pack_workspaces.json: {e}"))?;
    }
    let body = serde_json::to_string_pretty(data)
        .map_err(|e| format!("Gagal serialisasi pack_workspaces.json: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body).map_err(|e| format!("Gagal menulis pack_workspaces.json.tmp: {e}"))?;
    fs::rename(&tmp, path)
        .or_else(|_| {
            let _ = fs::remove_file(path);
            fs::rename(&tmp, path)
        })
        .map_err(|e| format!("Gagal menyimpan pack_workspaces.json: {e}"))
}

fn sanitize_pack_key(pack_id: &str) -> Result<String, String> {
    let clean = pack_id.trim().to_ascii_lowercase();
    if clean.is_empty()
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("pack_id tidak valid: '{pack_id}'"));
    }
    Ok(clean)
}

fn refresh_pack_ws_state(pack_id: &str, mut st: PackWorkspaceState) -> PackWorkspaceState {
    st.pack_id = pack_id.to_string();
    for entry in &mut st.workspaces {
        entry.exists = Path::new(&entry.path).is_dir();
    }
    if let Some(ref aid) = st.active_id {
        if !st.workspaces.iter().any(|w| &w.id == aid) {
            st.active_id = st.workspaces.first().map(|w| w.id.clone());
        }
    } else if let Some(first) = st.workspaces.first() {
        st.active_id = Some(first.id.clone());
    }
    st
}

pub(crate) fn list_all_pack_workspaces_map(state: &AppState) -> HashMap<String, PackWorkspaceState> {
    let path = pack_workspaces_file_path(state);
    load_pack_workspaces_file(&path).packs
}

pub async fn list_pack_workspaces(state: &AppState, pack_id: &str) -> Result<PackWorkspaceState, String> {
    let key = sanitize_pack_key(pack_id)?;
    let path = pack_workspaces_file_path(state);
    let file = load_pack_workspaces_file(&path);
    let st = file.packs.get(&key).cloned().unwrap_or_default();
    Ok(refresh_pack_ws_state(&key, st))
}

pub async fn add_pack_workspace(
    state: &AppState,
    pack_id: &str,
    folder_path: &str,
    display_name: Option<&str>,
) -> Result<PackWorkspaceState, String> {
    let key = sanitize_pack_key(pack_id)?;
    let raw_trimmed = folder_path.trim();
    if raw_trimmed.is_empty() {
        return Err("Path folder workspace tidak boleh kosong.".to_string());
    }
    let candidate = PathBuf::from(raw_trimmed);
    if !candidate.is_dir() {
        return Err(format!("Folder tidak ditemukan: {}", candidate.display()));
    }
    let canon = fs::canonicalize(&candidate).unwrap_or(candidate);
    let clean_path = crate::workspace::clean_path_string(&canon);

    crate::packs::assert_path_pack_exclusive(state, &key, &clean_path).await?;

    let file_path = pack_workspaces_file_path(state);
    let mut file = load_pack_workspaces_file(&file_path);
    let entry_state = file.packs.entry(key.clone()).or_insert_with(|| PackWorkspaceState {
        pack_id: key.clone(),
        active_id: None,
        workspaces: Vec::new(),
    });

    if let Some(existing) = entry_state
        .workspaces
        .iter()
        .find(|w| crate::workspace::paths_equal(&w.path, &clean_path))
    {
        entry_state.active_id = Some(existing.id.clone());
    } else {
        let derived_name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                canon
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "Workspace".to_string());
        let id = format!(
            "pws_{}_{}",
            key,
            &AppState::generate_token()[..8]
        );
        entry_state.workspaces.push(PackWorkspaceEntry {
            id: id.clone(),
            name: derived_name,
            path: clean_path,
            exists: true,
        });
        entry_state.active_id = Some(id);
    }

    let updated = refresh_pack_ws_state(&key, entry_state.clone());
    file.packs.insert(key.clone(), updated.clone());
    save_pack_workspaces_file(&file_path, &file)?;
    Ok(updated)
}

pub async fn set_active_pack_workspace(
    state: &AppState,
    pack_id: &str,
    workspace_id: &str,
) -> Result<PackWorkspaceState, String> {
    let key = sanitize_pack_key(pack_id)?;
    let target_id = workspace_id.trim();
    let file_path = pack_workspaces_file_path(state);
    let mut file = load_pack_workspaces_file(&file_path);
    let entry_state = file.packs.entry(key.clone()).or_insert_with(|| PackWorkspaceState {
        pack_id: key.clone(),
        active_id: None,
        workspaces: Vec::new(),
    });

    if !entry_state.workspaces.iter().any(|w| w.id == target_id) {
        return Err(format!("Pack workspace tidak ditemukan: '{target_id}'"));
    }
    entry_state.active_id = Some(target_id.to_string());
    let updated = refresh_pack_ws_state(&key, entry_state.clone());
    file.packs.insert(key.clone(), updated.clone());
    save_pack_workspaces_file(&file_path, &file)?;
    Ok(updated)
}

pub async fn remove_pack_workspace(
    state: &AppState,
    pack_id: &str,
    workspace_id: &str,
) -> Result<PackWorkspaceState, String> {
    let key = sanitize_pack_key(pack_id)?;
    let target_id = workspace_id.trim();
    let file_path = pack_workspaces_file_path(state);
    let mut file = load_pack_workspaces_file(&file_path);
    let entry_state = file.packs.entry(key.clone()).or_insert_with(|| PackWorkspaceState {
        pack_id: key.clone(),
        active_id: None,
        workspaces: Vec::new(),
    });

    entry_state.workspaces.retain(|w| w.id != target_id);
    if entry_state.active_id.as_deref() == Some(target_id) {
        entry_state.active_id = entry_state.workspaces.first().map(|w| w.id.clone());
    }
    let updated = refresh_pack_ws_state(&key, entry_state.clone());
    file.packs.insert(key.clone(), updated.clone());
    save_pack_workspaces_file(&file_path, &file)?;
    Ok(updated)
}

#[derive(Debug, Clone, Serialize)]
pub struct BundledPluginCandidate {
    pub name: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    pub path: String,
    pub pack_id: Option<String>,
    pub has_runtime: bool,
    pub has_ui: bool,
    pub already_installed: bool,
}

pub async fn list_bundled_plugins(state: &AppState) -> Vec<BundledPluginCandidate> {
    let (workspaces, installed) = {
        let cfg = state.config.read().await;
        (cfg.workspaces.clone(), cfg.installed_plugins.clone())
    };
    let active_ws_root = state.workspace_root.read().await.clone();

    let mut search_roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            search_roots.push(exe_dir.join("plugins"));
            search_roots.push(exe_dir.join("resources").join("plugins"));
        }
    }
    for ws in &workspaces {
        if ws.enabled {
            search_roots.push(PathBuf::from(&ws.path).join("plugins"));
        }
    }
    search_roots.push(active_ws_root.join("plugins"));

    let mut visited_roots: HashSet<PathBuf> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut candidates: Vec<BundledPluginCandidate> = Vec::new();

    for root in search_roots {
        let Ok(canon_root) = fs::canonicalize(&root) else {
            continue;
        };
        if !canon_root.is_dir() || !visited_roots.insert(canon_root.clone()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&canon_root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();

        for dir in dirs {
            if find_first_existing_rel(&dir, PLUGIN_MANIFEST_CANDIDATES).is_none() {
                continue;
            }
            let Ok((manifest, _)) = load_or_synthesize_manifest(&dir) else {
                continue;
            };
            let name = manifest.name.trim().to_string();
            if name.is_empty() || !seen_names.insert(name.to_ascii_lowercase()) {
                continue;
            }
            let pack_id = manifest
                .pack
                .as_ref()
                .and_then(|pk| crate::config::normalize_pack_id(&pk.id));
            let display_name = manifest
                .ui
                .as_ref()
                .and_then(|u| u.title.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    manifest
                        .pack
                        .as_ref()
                        .and_then(|pk| pk.display_name.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(name.as_str())
                .to_string();
            let has_runtime = manifest
                .runtime
                .as_ref()
                .is_some_and(|rt| !rt.kind.trim().is_empty());
            let has_ui = manifest
                .ui
                .as_ref()
                .is_some_and(|ui| !ui.entry.trim().is_empty());
            let already_installed = installed.iter().any(|p| {
                p.name.eq_ignore_ascii_case(&name)
                    || (pack_id.is_some()
                        && effective_plugin_pack(p).map(|pk| pk.id) == pack_id)
            });

            candidates.push(BundledPluginCandidate {
                name,
                display_name,
                version: manifest.version,
                description: manifest.description,
                path: clean_path_string(&dir),
                pack_id,
                has_runtime,
                has_ui,
                already_installed,
            });
        }
    }

    candidates.sort_by(|a, b| {
        let a_nb = a.pack_id.as_deref() == Some("notebook");
        let b_nb = b.pack_id.as_deref() == Some("notebook");
        b_nb.cmp(&a_nb)
            .then_with(|| b.pack_id.is_some().cmp(&a.pack_id.is_some()))
            .then_with(|| a.name.cmp(&b.name))
    });
    candidates
}

fn sync_bundled_subdir(src_dir: &Path, dst_dir: &Path, rel_dir: &Path) -> bool {
    let valid_rel = rel_dir.components().any(|c| matches!(c, Component::Normal(_)))
        && !rel_dir.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        });
    if !valid_rel {
        return false;
    }

    let src_sub = src_dir.join(rel_dir);
    let dst_sub = dst_dir.join(rel_dir);
    let Ok(canon_src_sub) = fs::canonicalize(&src_sub) else {
        return false;
    };
    if !canon_src_sub.is_dir() || !canon_src_sub.starts_with(src_dir) {
        return false;
    }

    let src_hashes = compute_owned_file_hashes(&canon_src_sub).ok();
    let dst_hashes = if dst_sub.is_dir() {
        compute_owned_file_hashes(&dst_sub).ok()
    } else if !dst_sub.exists() {
        Some(BTreeMap::new())
    } else {
        None
    };
    if src_hashes.is_none() || src_hashes == dst_hashes {
        return false;
    }

    let can_replace = if dst_sub.exists() {
        let is_symlink = fs::symlink_metadata(&dst_sub)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true);
        if is_symlink {
            false
        } else if let Ok(canon_dst_sub) = fs::canonicalize(&dst_sub) {
            if canon_dst_sub.starts_with(dst_dir) && canon_dst_sub != dst_dir {
                fs::remove_dir_all(&canon_dst_sub).is_ok()
            } else {
                false
            }
        } else {
            false
        }
    } else {
        true
    };
    if !can_replace {
        return false;
    }

    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    copy_plugin_tree_recursive(
        &canon_src_sub,
        &canon_src_sub,
        &dst_sub,
        &mut file_count,
        &mut total_bytes,
    )
    .is_ok()
}

fn sync_bundled_file(src_dir: &Path, dst_dir: &Path, filename: &str) -> bool {
    let src_file = src_dir.join(filename);
    let dst_file = dst_dir.join(filename);
    if !src_file.is_file() {
        return false;
    }
    if fs::symlink_metadata(&dst_file)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return false;
    }
    let Ok(src_bytes) = fs::read(&src_file) else {
        return false;
    };
    let dst_bytes = fs::read(&dst_file).ok();
    if dst_bytes.as_deref() == Some(src_bytes.as_slice()) {
        return false;
    }
    fs::write(&dst_file, &src_bytes).is_ok()
}

/// Refreshes bundled local plugin `ui/`, `server/`, `skills/`, and root config/manifest files
/// in-place when the bundled workspace copy is newer, leaving user `.venv`, secrets, and
/// runtime files untouched.
pub async fn sync_bundled_plugin_ui_assets(state: &AppState) -> usize {
    let candidates = list_bundled_plugins(state).await;
    if candidates.is_empty() {
        return 0;
    }

    let plugins_root = state.plugins_dir();
    let Ok(canon_plugins_root) = fs::canonicalize(&plugins_root) else {
        return 0;
    };

    let installed = {
        let cfg = state.config.read().await;
        cfg.installed_plugins.clone()
    };
    if installed.is_empty() {
        return 0;
    }

    let cand_by_name: HashMap<String, &BundledPluginCandidate> = candidates
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();

    let mut updates: HashMap<String, InstalledPluginRecord> = HashMap::new();

    for rec in &installed {
        let is_local = rec.source_kind == "local"
            || rec.source == "local"
            || rec.source.starts_with("local:");
        if !is_local {
            continue;
        }
        let Some(cand) = cand_by_name.get(&rec.name.to_ascii_lowercase()) else {
            continue;
        };
        let Ok(src_dir) = fs::canonicalize(&cand.path) else {
            continue;
        };
        let Ok(dst_dir) = fs::canonicalize(&rec.install_dir) else {
            continue;
        };
        if !dst_dir.starts_with(&canon_plugins_root) || dst_dir == canon_plugins_root {
            continue;
        }
        if src_dir == dst_dir {
            continue;
        }
        let Ok((manifest, _)) = load_or_synthesize_manifest(&src_dir) else {
            continue;
        };

        let mut changed = false;

        if let Some(ref ui_manifest) = manifest.ui {
            let entry_trim = ui_manifest.entry.trim();
            let valid_entry = !entry_trim.is_empty()
                && !entry_trim.contains('\\')
                && !entry_trim.contains('\0')
                && !entry_trim.contains(':')
                && !Path::new(entry_trim).components().any(|c| {
                    matches!(
                        c,
                        Component::ParentDir | Component::RootDir | Component::Prefix(_)
                    )
                });
            if valid_entry {
                if let Some(ui_rel_dir) = Path::new(entry_trim)
                    .parent()
                    .filter(|p| p.components().any(|c| matches!(c, Component::Normal(_))))
                {
                    if sync_bundled_subdir(&src_dir, &dst_dir, ui_rel_dir) {
                        changed = true;
                    }
                }
            }
        }

        for sub_name in ["server", "skills"] {
            if src_dir.join(sub_name).is_dir()
                && sync_bundled_subdir(&src_dir, &dst_dir, Path::new(sub_name))
            {
                changed = true;
            }
        }

        for rel_file in ["plugin.json", "mcp.json", "pyproject.toml", "uv.lock", "README.md"] {
            if sync_bundled_file(&src_dir, &dst_dir, rel_file) {
                changed = true;
            }
        }

        let new_hash = compute_plugin_manifest_hash(&dst_dir);
        let next_pack_id = manifest
            .pack
            .as_ref()
            .and_then(|pk| crate::config::normalize_pack_id(&pk.id));
        let next_pack_display_name = manifest
            .pack
            .as_ref()
            .and_then(|pk| pk.display_name.clone());
        let next_pack_allowlist = manifest
            .pack
            .as_ref()
            .map(|pk| pk.builtin_allowlist.clone())
            .unwrap_or_default();
        let next_required_secrets = match load_plugin_mcp_file(&dst_dir) {
            Ok(Some(mcp)) => extract_secret_placeholders(&mcp),
            _ => Vec::new(),
        };
        let next_runtime_status = if manifest
            .runtime
            .as_ref()
            .is_some_and(|rt| rt.kind.trim().eq_ignore_ascii_case("uv"))
        {
            if is_plugin_runtime_provisioned(&state.plugin_runtimes_root(), &rec.id) {
                "ready".to_string()
            } else if rec.runtime_status.is_empty() {
                "not_provisioned".to_string()
            } else {
                rec.runtime_status.clone()
            }
        } else {
            String::new()
        };
        let meta_differs = rec.description != manifest.description
            || rec.version != manifest.version
            || rec.ui != manifest.ui
            || rec.pack_id != next_pack_id
            || rec.pack_display_name != next_pack_display_name
            || rec.pack_builtin_allowlist != next_pack_allowlist
            || rec.runtime != manifest.runtime
            || rec.required_secrets != next_required_secrets
            || rec.runtime_status != next_runtime_status
            || rec.manifest_sha256 != new_hash;

        if changed || meta_differs {
            let mut updated = rec.clone();
            updated.description = manifest.description;
            updated.version = manifest.version;
            updated.ui = manifest.ui;
            updated.pack_id = next_pack_id;
            updated.pack_display_name = next_pack_display_name;
            updated.pack_builtin_allowlist = next_pack_allowlist;
            updated.runtime = manifest.runtime;
            updated.required_secrets = next_required_secrets;
            updated.runtime_status = next_runtime_status;
            updated.manifest_sha256 = new_hash;
            if let Ok(owned) = compute_owned_file_hashes(&dst_dir) {
                updated.owned_files = owned;
            }
            if let Ok(meta_json) = serde_json::to_string_pretty(&updated) {
                let _ = fs::write(dst_dir.join(".airlock-meta.json"), meta_json);
            }
            updates.insert(updated.id.clone(), updated);
        }
    }

    if updates.is_empty() {
        return 0;
    }

    let synced_count = updates.len();
    {
        let mut cfg = state.config.write().await;
        for rec in &mut cfg.installed_plugins {
            if let Some(updated) = updates.get(&rec.id) {
                *rec = updated.clone();
            }
        }
    }
    state.save_config_state().await;
    synced_count
}
