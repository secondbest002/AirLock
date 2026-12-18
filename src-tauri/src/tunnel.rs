use crate::process_util::{configure_child_process_group, kill_pid_tree, terminate_and_reap_child};
use crate::state::AppState;
use crate::tauri_compat::Emitter;
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

static TRYCLOUDFLARE_URL_RE: OnceLock<Regex> = OnceLock::new();
static TAILSCALE_URL_RE: OnceLock<Regex> = OnceLock::new();

fn trycloudflare_url_regex() -> &'static Regex {
    TRYCLOUDFLARE_URL_RE.get_or_init(|| {
        Regex::new(r"https://[a-zA-Z0-9-]+\.trycloudflare\.com").expect("valid tunnel regex")
    })
}

fn tailscale_url_regex() -> &'static Regex {
    TAILSCALE_URL_RE
        .get_or_init(|| Regex::new(r"https://[a-zA-Z0-9.-]+\.ts\.net").expect("valid ts regex"))
}

fn find_binary(name: &str, extra_candidates: &[PathBuf]) -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = if cfg!(target_os = "windows") {
                dir.join(format!("{name}.exe"))
            } else {
                dir.join(name)
            };
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for path in extra_candidates {
        if path.is_file() {
            return Some(path.clone());
        }
    }
    None
}

fn find_cloudflared_binary() -> Option<PathBuf> {
    let mut extras = Vec::new();
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        extras.push(
            PathBuf::from(local_app)
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join("cloudflared.exe"),
        );
    }
    extras.push(PathBuf::from(
        r"C:\Program Files (x86)\cloudflared\cloudflared.exe",
    ));
    extras.push(PathBuf::from(
        r"C:\Program Files\cloudflared\cloudflared.exe",
    ));
    find_binary("cloudflared", &extras)
}

fn find_tailscale_binary() -> Option<PathBuf> {
    let extras = vec![PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe")];
    find_binary("tailscale", &extras)
}

fn spawn_cloudflared(args: &[&str], tunnel_token: Option<&str>) -> Result<Child, String> {
    let Some(bin) = find_cloudflared_binary() else {
        return Err(
            "Binary `cloudflared` tidak ditemukan. Instal cloudflared resmi (mis. via winget, brew, atau package manager OS / https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/) alih-alih fallback npx."
                .to_string(),
        );
    };
    let mut cmd = Command::new(bin);
    cmd.args(args);

    if let Some(tok) = tunnel_token {
        cmd.env("TUNNEL_TOKEN", tok);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_child_process_group(&mut cmd);

    cmd.spawn()
        .map_err(|e| format!("Gagal menjalankan cloudflared: {e}"))
}

fn normalize_public_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&candidate).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?;
    let lower_host = host.to_ascii_lowercase();
    if lower_host == "localhost"
        || lower_host.ends_with(".localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback() || ip.is_unspecified())
            .unwrap_or(false)
    {
        return None;
    }
    Some(candidate)
}

pub async fn start_tunnel(state: Arc<AppState>, provider: String) -> Result<(), String> {
    if state.tunnel_running.load(Ordering::SeqCst) {
        return Ok(());
    }

    let trimmed = provider.trim();
    let normalized_provider = if trimmed.eq_ignore_ascii_case("tailscale") {
        "tailscale".to_string()
    } else if trimmed.eq_ignore_ascii_case("cloudflare_named") {
        "cloudflare_named".to_string()
    } else {
        "cloudflare".to_string()
    };
    *state.tunnel_provider.write().await = normalized_provider.clone();
    let generation = state
        .tunnel_generation
        .fetch_add(1, Ordering::SeqCst)
        .wrapping_add(1);
    state.tunnel_desired.store(true, Ordering::SeqCst);
    state
        .append_tunnel_log(format!("Tunnel dimulai (provider: {normalized_provider})..."))
        .await;

    match normalized_provider.as_str() {
        "tailscale" => start_tailscale_funnel(state, generation).await,
        "cloudflare_named" => start_cloudflare_named(state, generation).await,
        _ => start_cloudflare_http2(state, generation).await,
    }
}

fn is_tunnel_health_status_ok(status: reqwest::StatusCode) -> bool {
    status.is_success()
}

fn spawn_tunnel_health_watchdog(
    state: Arc<AppState>,
    generation: u64,
    allow_auto_restart: bool,
    watchdog_killed: Option<Arc<std::sync::atomic::AtomicBool>>,
    healthy_since: Option<Arc<tokio::sync::Mutex<Option<std::time::Instant>>>>,
) {
    tokio::spawn(async move {
        // Give the tunnel process a brief warmup window to register with edge
        tokio::time::sleep(Duration::from_secs(15)).await;
        let mut consecutive_failures: u8 = 0;
        let mut was_degraded = false;

        loop {
            if !state.tunnel_desired.load(Ordering::SeqCst)
                || state.tunnel_generation.load(Ordering::SeqCst) != generation
            {
                return;
            }

            let url_opt = state.tunnel_url.read().await.clone();
            let Some(base_url) = url_opt else {
                tokio::time::sleep(Duration::from_secs(15)).await;
                continue;
            };

            let health_url = format!("{}/health", base_url.trim_end_matches('/'));
            let probe = tokio::time::timeout(
                Duration::from_secs(8),
                state.http_client.get(&health_url).send(),
            )
            .await;

            let ok = matches!(probe, Ok(Ok(ref resp)) if is_tunnel_health_status_ok(resp.status()));
            if ok {
                consecutive_failures = 0;
                if let Some(ref hs) = healthy_since {
                    let mut guard = hs.lock().await;
                    if guard.is_none() {
                        *guard = Some(std::time::Instant::now());
                    }
                }
                if was_degraded {
                    was_degraded = false;
                    let provider = state.tunnel_provider.read().await.clone();
                    let healthy_label = match provider.as_str() {
                        "cloudflare_named" => "Connected (Cloudflare Named Tunnel)".to_string(),
                        "tailscale" => "Connected (Tailscale Funnel — Permanen)".to_string(),
                        _ => "Connected (Cloudflare HTTP/2)".to_string(),
                    };
                    *state.tunnel_status.write().await = healthy_label;
                    state
                        .append_tunnel_log("Health-check tunnel pulih (edge 200 OK).".to_string())
                        .await;
                    state.emit_dashboard().await;
                }
                tokio::time::sleep(Duration::from_secs(45)).await;
                continue;
            }

            consecutive_failures = consecutive_failures.saturating_add(1);
            if let Some(ref hs) = healthy_since {
                *hs.lock().await = None;
            }
            let reason = match probe {
                Err(_) => "timeout (>8s)".to_string(),
                Ok(Err(e)) => format!("network error: {e}"),
                Ok(Ok(resp)) => format!("HTTP {}", resp.status().as_u16()),
            };

            if consecutive_failures < 3 {
                state
                    .append_tunnel_log(format!(
                        "Health-check tunnel gagal ({consecutive_failures}/3): {reason}. Mencoba lagi dalam 10s..."
                    ))
                    .await;
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }

            if !state.tunnel_desired.load(Ordering::SeqCst)
                || state.tunnel_generation.load(Ordering::SeqCst) != generation
            {
                return;
            }

            if allow_auto_restart {
                if let Some(ref wk) = watchdog_killed {
                    wk.store(true, Ordering::SeqCst);
                }
                state
                    .append_tunnel_log(format!(
                        "Health-check tunnel gagal 3x ({reason}) — terindikasi half-open/zombie. Me-restart cloudflared..."
                    ))
                    .await;
                let stale_child = {
                    let mut guard = state.tunnel_child.lock().await;
                    guard.take()
                };
                if let Some(mut child) = stale_child {
                    if let Some(pid) = child.id() {
                        kill_pid_tree(pid);
                    }
                    let _ = child.kill().await;
                }
                // Existing stderr EOF supervisor in start_cloudflare_named_attempt will reconnect
                // with exponential backoff and spawn a fresh watchdog on the next attempt.
                return;
            } else {
                was_degraded = true;
                *state.tunnel_status.write().await =
                    format!("Degraded (Edge tidak merespons: {reason})");
                state
                    .append_tunnel_log(format!(
                        "Tunnel terdeteksi degraded ({reason}). Pertimbangkan restart tunnel jika koneksi tetap gagal."
                    ))
                    .await;
                state.emit_dashboard().await;
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
    });
}

async fn start_tailscale_funnel(state: Arc<AppState>, generation: u64) -> Result<(), String> {
    let ts_bin = find_tailscale_binary().ok_or_else(|| {
        "Tailscale tidak ditemukan. Instal lewat `winget install Tailscale.Tailscale`, login akun, dan aktifkan Funnel di tailnet Anda."
            .to_string()
    })?;

    let port = state.server_port.load(Ordering::SeqCst);
    let local_url = format!("http://127.0.0.1:{port}");
    state
        .append_tunnel_log(format!("Menjalankan `tailscale funnel --bg {local_url}`"))
        .await;

    let mut funnel_cmd = Command::new(&ts_bin);
    funnel_cmd
        .args(["funnel", "--bg", &local_url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    funnel_cmd.creation_flags(0x08000000);

    let out = tokio::time::timeout(Duration::from_secs(15), funnel_cmd.output())
        .await
        .map_err(|_| "Timeout menjalankan `tailscale funnel --bg`.".to_string())?
        .map_err(|e| format!("Gagal menjalankan tailscale funnel: {e}"))?;

    let stdout_str = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr_str = String::from_utf8_lossy(&out.stderr).to_string();
    for line in stdout_str.lines().chain(stderr_str.lines()) {
        state.append_tunnel_log(line.to_string()).await;
    }

    if !out.status.success() {
        return Err(format!(
            "Tailscale Funnel gagal ({}): {} {}",
            out.status,
            stdout_str.trim(),
            stderr_str.trim()
        ));
    }

    let mut status_cmd = Command::new(&ts_bin);
    status_cmd
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    status_cmd.creation_flags(0x08000000);

    let st_out = tokio::time::timeout(Duration::from_secs(10), status_cmd.output())
        .await
        .map_err(|_| "Timeout membaca `tailscale status --json`.".to_string())?
        .map_err(|e| format!("Gagal membaca status Tailscale: {e}"))?;

    let status_json: Value = serde_json::from_slice(&st_out.stdout)
        .map_err(|e| format!("Gagal mem-parsing output JSON Tailscale: {e}"))?;
    let dns_raw = status_json["Self"]["DNSName"]
        .as_str()
        .unwrap_or("")
        .trim_end_matches('.');
    if dns_raw.is_empty() {
        return Err(
            "Tailscale aktif tetapi DNSName belum tersedia. Pastikan MagicDNS & HTTPS aktif di Tailscale Admin."
                .to_string(),
        );
    }

    let public_url = format!("https://{dns_raw}");
    state
        .append_tunnel_log(format!("Tailscale Funnel aktif di {public_url}"))
        .await;
    state.tunnel_running.store(true, Ordering::SeqCst);
    *state.tunnel_url.write().await = Some(public_url);
    *state.tunnel_status.write().await = "Connected (Tailscale Funnel — Permanen)".to_string();
    state.touch_activity().await;
    state.emit_dashboard().await;
    spawn_tunnel_health_watchdog(state, generation, false, None, None);
    Ok(())
}

async fn start_cloudflare_named(state: Arc<AppState>, generation: u64) -> Result<(), String> {
    let token = state
        .provider_secrets
        .read()
        .await
        .cloudflare_tunnel_token
        .trim()
        .to_string();
    let raw_public_url = state.config.read().await.cloudflare_public_url.clone();

    if token.is_empty() {
        state.tunnel_desired.store(false, Ordering::SeqCst);
        return Err(
            "Cloudflare Tunnel Token belum dikonfigurasi. Isi token Named Tunnel terlebih dahulu."
                .to_string(),
        );
    }

    let normalized_url = normalize_public_url(&raw_public_url);
    start_cloudflare_named_attempt(state, token, normalized_url, 0, generation).await
}

fn start_cloudflare_named_attempt(
    state: Arc<AppState>,
    token: String,
    normalized_url: Option<String>,
    attempt: u32,
    generation: u64,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> {
    Box::pin(async move {
        let mut child = spawn_cloudflared(
            &["tunnel", "--no-autoupdate", "--protocol", "http2", "run"],
            Some(&token),
        )?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let started_at = std::time::Instant::now();

        {
            let mut guard = state.tunnel_child.lock().await;
            if let Some(mut old_child) = guard.take() {
                terminate_and_reap_child(&mut old_child).await;
            }
            *guard = Some(child);
        }

        let status_label = if normalized_url.is_some() {
            "Connected (Cloudflare Named Tunnel)".to_string()
        } else {
            "Running (Named Tunnel — isi Public URL untuk Copy 1-Click)".to_string()
        };

        state.tunnel_running.store(true, Ordering::SeqCst);
        *state.tunnel_url.write().await = normalized_url.clone();
        *state.tunnel_status.write().await = status_label;
        state.touch_activity().await;
        state.emit_dashboard().await;
        let watchdog_killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let healthy_since: Arc<tokio::sync::Mutex<Option<std::time::Instant>>> =
            Arc::new(tokio::sync::Mutex::new(None));
        spawn_tunnel_health_watchdog(
            state.clone(),
            generation,
            true,
            Some(watchdog_killed.clone()),
            Some(healthy_since.clone()),
        );

        if let Some(out) = stdout {
            let st = state.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    st.append_tunnel_log(line).await;
                }
            });
        }

        if let Some(err) = stderr {
            let st = state.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    st.append_tunnel_log(line).await;
                }
                if !st.tunnel_desired.load(Ordering::SeqCst)
                    || st.tunnel_generation.load(Ordering::SeqCst) != generation
                {
                    if st.tunnel_generation.load(Ordering::SeqCst) == generation
                        && st.tunnel_running.swap(false, Ordering::SeqCst)
                    {
                        *st.tunnel_url.write().await = None;
                        *st.tunnel_status.write().await = "Tunnel berhenti".to_string();
                        st.append_tunnel_log("Cloudflare Named Tunnel berhenti.".to_string())
                            .await;
                        st.emit_dashboard().await;
                    }
                    return;
                }

                // Unexpected exit while desired: supervised exponential backoff reconnect.
                // Only reset attempt counter after sustained healthy uptime (not watchdog kill).
                let sustained_healthy = !watchdog_killed.load(Ordering::SeqCst)
                    && healthy_since
                        .lock()
                        .await
                        .map(|t| t.elapsed() >= Duration::from_secs(60))
                        .unwrap_or(false);
                let _ = started_at;
                let next_attempt = if sustained_healthy {
                    1
                } else {
                    attempt.saturating_add(1)
                };
                if next_attempt > 5 {
                    st.tunnel_desired.store(false, Ordering::SeqCst);
                    st.tunnel_running.store(false, Ordering::SeqCst);
                    *st.tunnel_url.write().await = None;
                    *st.tunnel_status.write().await =
                        "Named Tunnel berhenti (5x gagal reconnect — cek jaringan/token)"
                            .to_string();
                    st.append_tunnel_log(
                        "Cloudflare Named Tunnel berhenti setelah 5 percobaan reconnect."
                            .to_string(),
                    )
                    .await;
                    st.emit_dashboard().await;
                    return;
                }

                let delay_secs = (1u64 << next_attempt.min(5)).min(30);
                st.tunnel_running.store(false, Ordering::SeqCst);
                *st.tunnel_status.write().await =
                    format!("Reconnecting Named Tunnel ({next_attempt}/5 dalam {delay_secs}s)...");
                st.append_tunnel_log(format!(
                    "Named Tunnel terputus tak terduga. Mencoba reconnect #{next_attempt}/5 dalam {delay_secs}s..."
                ))
                .await;
                st.emit_dashboard().await;

                tokio::time::sleep(Duration::from_secs(delay_secs)).await;
                if !st.tunnel_desired.load(Ordering::SeqCst)
                    || st.tunnel_generation.load(Ordering::SeqCst) != generation
                {
                    return;
                }
                if let Err(e) = start_cloudflare_named_attempt(
                    st.clone(),
                    token,
                    normalized_url,
                    next_attempt,
                    generation,
                )
                .await
                {
                    st.tunnel_desired.store(false, Ordering::SeqCst);
                    st.tunnel_running.store(false, Ordering::SeqCst);
                    *st.tunnel_status.write().await = format!("Reconnect gagal: {e}");
                    st.append_tunnel_log(format!("Reconnect Named Tunnel gagal: {e}"))
                        .await;
                    st.emit_dashboard().await;
                }
            });
        }

        Ok(())
    })
}

async fn start_cloudflare_http2(state: Arc<AppState>, generation: u64) -> Result<(), String> {
    let port = state.server_port.load(Ordering::SeqCst);
    let local_url = format!("http://127.0.0.1:{port}");

    let mut child = spawn_cloudflared(
        &[
            "tunnel",
            "--url",
            &local_url,
            "--protocol",
            "http2",
            "--no-autoupdate",
        ],
        None,
    )?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    {
        let mut guard = state.tunnel_child.lock().await;
        *guard = Some(child);
    }

    state.tunnel_running.store(true, Ordering::SeqCst);
    {
        let mut status = state.tunnel_status.write().await;
        *status = "Menunggu URL trycloudflare.com (HTTP/2)...".to_string();
    }
    state.touch_activity().await;
    state.emit_dashboard().await;
    spawn_tunnel_health_watchdog(state.clone(), generation, false, None, None);

    let url_re = trycloudflare_url_regex();

    if let Some(out) = stdout {
        let st = state.clone();
        let re = url_re;
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(m) = re.find(&line) {
                    let found = m.as_str().to_string();
                    *st.tunnel_url.write().await = Some(found);
                    *st.tunnel_status.write().await = "Connected (Cloudflare HTTP/2)".to_string();
                    st.emit_dashboard().await;
                }
                st.append_tunnel_log(line).await;
            }
        });
    }

    if let Some(err) = stderr {
        let st = state.clone();
        let re = url_re;
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(m) = re.find(&line) {
                    let found = m.as_str().to_string();
                    *st.tunnel_url.write().await = Some(found);
                    *st.tunnel_status.write().await = "Connected (Cloudflare HTTP/2)".to_string();
                    st.emit_dashboard().await;
                }
                st.append_tunnel_log(line).await;
            }
            let unexpected = st.tunnel_desired.swap(false, Ordering::SeqCst);
            if st.tunnel_running.swap(false, Ordering::SeqCst) {
                *st.tunnel_url.write().await = None;
                *st.tunnel_status.write().await = "Tunnel berhenti".to_string();
                st.append_tunnel_log("Cloudflare Quick Tunnel berhenti.".to_string())
                    .await;
                if unexpected {
                    if let Some(app) = st.app_handle.read().await.clone() {
                        let _ = app.emit("tunnel-dropped", "cloudflare");
                    }
                }
                st.emit_dashboard().await;
            }
        });
    }

    Ok(())
}

pub async fn stop_tunnel(state: &Arc<AppState>) {
    state.tunnel_desired.store(false, Ordering::SeqCst);
    state.tunnel_generation.fetch_add(1, Ordering::SeqCst);
    let provider = state.tunnel_provider.read().await.clone();
    if provider == "tailscale" {
        if let Some(ts_bin) = find_tailscale_binary() {
            let mut off_cmd = Command::new(ts_bin);
            off_cmd
                .args(["funnel", "--https=443", "off"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(target_os = "windows")]
            off_cmd.creation_flags(0x08000000);
            if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(5), off_cmd.output()).await
            {
                let out_str = String::from_utf8_lossy(&out.stdout);
                let err_str = String::from_utf8_lossy(&out.stderr);
                for line in out_str.lines().chain(err_str.lines()) {
                    state.append_tunnel_log(line.to_string()).await;
                }
            }
        }
    }

    let child_opt = {
        let mut guard = state.tunnel_child.lock().await;
        guard.take()
    };

    if let Some(mut child) = child_opt {
        if let Some(pid) = child.id() {
            kill_pid_tree(pid);
        }
        let _ = child.kill().await;
    }

    state.tunnel_running.store(false, Ordering::SeqCst);
    *state.tunnel_url.write().await = None;
    *state.tunnel_status.write().await = "Belum aktif".to_string();
    state.append_tunnel_log("Tunnel dihentikan.".to_string()).await;
    state.emit_dashboard().await;
}

pub async fn sync_existing_tailscale_funnel(state: Arc<AppState>) {
    let Some(ts_bin) = find_tailscale_binary() else {
        return;
    };

    let mut cmd = Command::new(ts_bin);
    cmd.args(["funnel", "status"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);

    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await else {
        return;
    };
    if !out.status.success() {
        return;
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let port_needle = format!(":{}", state.server_port.load(Ordering::SeqCst));
    if !stdout.contains(&port_needle) {
        return;
    }

    let ts_re = tailscale_url_regex();
    if let Some(m) = ts_re.find(&stdout) {
        *state.tunnel_provider.write().await = "tailscale".to_string();
        state.tunnel_running.store(true, Ordering::SeqCst);
        *state.tunnel_url.write().await = Some(m.as_str().to_string());
        *state.tunnel_status.write().await = "Connected (Tailscale Funnel — Permanen)".to_string();
        state
            .append_tunnel_log(format!("Terdeteksi Tailscale Funnel aktif di {}", m.as_str()))
            .await;
        state.emit_dashboard().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tunnel_health_status_ok_predicate() {
        assert!(is_tunnel_health_status_ok(reqwest::StatusCode::OK));
        assert!(!is_tunnel_health_status_ok(reqwest::StatusCode::BAD_GATEWAY));
        assert!(!is_tunnel_health_status_ok(
            reqwest::StatusCode::SERVICE_UNAVAILABLE
        ));
        assert!(!is_tunnel_health_status_ok(
            reqwest::StatusCode::GATEWAY_TIMEOUT
        ));
    }
}
