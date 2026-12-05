//! BP-22 Pillar 2: Phantom-Token Credential Proxy (loopback Axum egress proxy with L7 allowlist).

use crate::os_sandbox::resolve_and_validate_egress_host;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::Utc;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use tokio::sync::{oneshot, RwLock};
use url::Url;

const TARGET_URL_HEADER: &str = "x-airlock-target-url";
const REDACTED_MARKER: &str = "[REDACTED_SECRET]";

/// L7 egress allowlist rule binding a secret key to an allowed `(host, methods, path_prefix)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressRule {
    pub host: String,
    pub methods: Vec<String>,
    pub path_prefix: String,
    pub secret_key: String,
}

#[derive(Clone)]
struct SecretEntry {
    phantom_token: String,
    real_secret: String,
}

/// In-memory vault mapping logical secret keys to phantom tokens, real secrets, and L7 egress rules.
#[derive(Default)]
pub struct PhantomVault {
    entries: HashMap<String, SecretEntry>,
    rules: Vec<EgressRule>,
}

impl fmt::Debug for PhantomVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PhantomVault")
            .field("secret_keys", &self.entries.keys().collect::<Vec<_>>())
            .field("rules", &self.rules)
            .finish()
    }
}

impl PhantomVault {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a real secret with an L7 egress rule and returns its generated `phantom_<32-hex>` token.
    pub fn register_secret(
        &mut self,
        secret_key: impl Into<String>,
        real_secret: impl Into<String>,
        mut rule: EgressRule,
    ) -> String {
        let key = secret_key.into();
        let secret = real_secret.into();
        rule.secret_key = key.clone();

        let phantom_token = if let Some(existing) = self.entries.get_mut(&key) {
            existing.real_secret = secret;
            existing.phantom_token.clone()
        } else {
            let token = generate_phantom_token(&key);
            self.entries.insert(
                key,
                SecretEntry {
                    phantom_token: token.clone(),
                    real_secret: secret,
                },
            );
            token
        };

        self.rules.push(rule);
        phantom_token
    }

    /// Adds an additional L7 egress rule for an already-registered secret key.
    pub fn add_rule(&mut self, rule: EgressRule) {
        self.rules.push(rule);
    }

    /// Returns the phantom token for a registered secret key, if present.
    pub fn phantom_token_for(&self, secret_key: &str) -> Option<&str> {
        self.entries
            .get(secret_key)
            .map(|entry| entry.phantom_token.as_str())
    }

    /// Returns all configured L7 egress rules.
    pub fn rules(&self) -> &[EgressRule] {
        &self.rules
    }

    /// Produces child-process environment variables (`AIRLOCK_PHANTOM_<KEY>=phantom_<32-hex>`).
    /// Real secrets are never included in this map.
    pub fn child_env_vars(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        for (key, entry) in &self.entries {
            let env_name = format!("AIRLOCK_PHANTOM_{}", sanitize_env_key(key));
            env.insert(env_name, entry.phantom_token.clone());
        }
        env
    }

    fn real_secret_for(&self, secret_key: &str) -> Option<(&str, &str)> {
        self.entries
            .get(secret_key)
            .map(|entry| (entry.phantom_token.as_str(), entry.real_secret.as_str()))
    }
}

fn sanitize_env_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for ch in key.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    out
}

fn generate_phantom_token(secret_key: &str) -> String {
    let mut random_bytes = [0u8; 32];
    OsRng.fill_bytes(&mut random_bytes);

    let mut hasher = Sha256::new();
    hasher.update(b"airlock-phantom-v1:");
    hasher.update(secret_key.as_bytes());
    hasher.update(b":");
    hasher.update(random_bytes);
    let digest = hasher.finalize();

    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!("phantom_{hex}")
}

/// Evaluates an outbound request `(host, method, path)` against the vault's L7 egress allowlist.
pub fn evaluate_egress_request<'a>(
    vault: &'a PhantomVault,
    host: &str,
    method: &str,
    path: &str,
) -> Result<&'a EgressRule, String> {
    let normalized_host = normalize_host(host);
    let normalized_path = if path.is_empty() { "/" } else { path };

    for rule in &vault.rules {
        if !host_matches(&rule.host, &normalized_host) {
            continue;
        }
        if !method_matches(&rule.methods, method) {
            continue;
        }
        if !path_prefix_matches(&rule.path_prefix, normalized_path) {
            continue;
        }
        return Ok(rule);
    }

    Err(format!(
        "Egress denied by L7 allowlist: {} {}{}",
        method.to_ascii_uppercase(),
        normalized_host,
        normalized_path
    ))
}

fn normalize_host(host: &str) -> String {
    let trimmed = host.trim();
    if let Some(stripped) = trimmed.strip_prefix('[') {
        if let Some((v6, _)) = stripped.split_once(']') {
            return v6.to_ascii_lowercase();
        }
    }
    // Strip trailing :port for IPv4 or hostname (leave raw IPv6 untouched if multiple colons).
    if trimmed.matches(':').count() == 1 {
        if let Some((h, _port)) = trimmed.split_once(':') {
            return h.to_ascii_lowercase();
        }
    }
    trimmed.to_ascii_lowercase()
}

fn host_matches(rule_host: &str, request_host: &str) -> bool {
    normalize_host(rule_host) == request_host
}

fn method_matches(allowed_methods: &[String], method: &str) -> bool {
    allowed_methods
        .iter()
        .any(|allowed| allowed == "*" || allowed.eq_ignore_ascii_case(method))
}

fn path_prefix_matches(prefix: &str, path: &str) -> bool {
    let trimmed = prefix.trim();
    if trimmed.is_empty() || trimmed == "/" || trimmed == "*" {
        return true;
    }
    if let Some(base) = trimmed.strip_suffix('*') {
        return path.starts_with(base);
    }
    if trimmed.ends_with('/') {
        return path.starts_with(trimmed);
    }
    path == trimmed
        || path
            .strip_prefix(trimmed)
            .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('?'))
}

/// Swaps phantom tokens belonging to `rule.secret_key` with their real secret inside `text`.
/// Returns `(updated_text, replacements_count)`.
pub fn swap_phantom_tokens_in_text(
    vault: &PhantomVault,
    rule: &EgressRule,
    text: &str,
) -> (String, usize) {
    let Some((phantom, real)) = vault.real_secret_for(&rule.secret_key) else {
        return (text.to_string(), 0);
    };
    if phantom.is_empty() || !text.contains(phantom) {
        return (text.to_string(), 0);
    }
    let count = text.matches(phantom).count();
    (text.replace(phantom, real), count)
}

/// Strips every real secret registered in `vault` from `text` prior to logging.
pub fn strip_real_secrets_for_log(vault: &PhantomVault, text: &str) -> String {
    let mut secrets: Vec<&str> = vault
        .entries
        .values()
        .map(|entry| entry.real_secret.as_str())
        .filter(|secret| !secret.is_empty())
        .collect();

    // Replace longer secrets first to avoid partial masking leaks.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));

    let mut sanitized = text.to_string();
    for secret in secrets {
        if sanitized.contains(secret) {
            sanitized = sanitized.replace(secret, REDACTED_MARKER);
        }
    }
    sanitized
}

/// Redacted audit record emitted by the local phantom egress proxy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyAuditEntry {
    pub timestamp: String,
    pub method: String,
    pub target_url: String,
    pub status: u16,
    pub allowed: bool,
    pub tokens_swapped: usize,
    pub note: String,
}

/// Handle to a running loopback Axum phantom credential proxy.
pub struct PhantomProxyHandle {
    addr: SocketAddr,
    base_url: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    audit_log: Arc<RwLock<Vec<ProxyAuditEntry>>>,
}

impl PhantomProxyHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn audit_log(&self) -> Vec<ProxyAuditEntry> {
        self.audit_log.read().await.clone()
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for PhantomProxyHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone)]
struct ProxyState {
    vault: Arc<PhantomVault>,
    client: reqwest::Client,
    allow_loopback_upstream_for_test: bool,
    audit_log: Arc<RwLock<Vec<ProxyAuditEntry>>>,
}

/// Spawns an ephemeral loopback Axum proxy bound to `127.0.0.1:0` that enforces L7 allowlist rules,
/// resolved-address SSRF checks, phantom-to-real token swapping, and secret-redacted audit logging.
pub async fn spawn_phantom_proxy(
    vault: Arc<PhantomVault>,
    allow_loopback_upstream_for_test: bool,
) -> Result<PhantomProxyHandle, String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|err| format!("Failed to bind phantom proxy on 127.0.0.1:0: {err}"))?;
    let addr = listener
        .local_addr()
        .map_err(|err| format!("Failed to inspect phantom proxy local address: {err}"))?;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| format!("Failed to initialize upstream HTTP client: {err}"))?;

    let audit_log = Arc::new(RwLock::new(Vec::new()));
    let state = ProxyState {
        vault,
        client,
        allow_loopback_upstream_for_test,
        audit_log: Arc::clone(&audit_log),
    };

    let app = Router::new().fallback(proxy_handler).with_state(state);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        let _ = shutdown_rx.await;
    });

    tokio::spawn(async move {
        let _ = server.await;
    });

    Ok(PhantomProxyHandle {
        addr,
        base_url: format!("http://{addr}"),
        shutdown_tx: Some(shutdown_tx),
        audit_log,
    })
}

async fn proxy_handler(
    State(state): State<ProxyState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let raw_target = match extract_target_url(&uri, &headers) {
        Some(target) => target,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                "Missing target URL (provide `x-airlock-target-url` header or `?target=` query parameter)",
            )
                .into_response();
        }
    };

    let parsed_url = match Url::parse(&raw_target) {
        Ok(url) if url.scheme() == "http" || url.scheme() == "https" => url,
        Ok(url) => {
            let msg = format!("Unsupported proxy target scheme: {}", url.scheme());
            record_audit(
                &state,
                method.as_str(),
                &raw_target,
                StatusCode::FORBIDDEN.as_u16(),
                false,
                0,
                &msg,
            )
            .await;
            return (StatusCode::FORBIDDEN, msg).into_response();
        }
        Err(err) => {
            let msg = format!("Invalid target URL: {err}");
            record_audit(
                &state,
                method.as_str(),
                &raw_target,
                StatusCode::BAD_REQUEST.as_u16(),
                false,
                0,
                &msg,
            )
            .await;
            return (StatusCode::BAD_REQUEST, msg).into_response();
        }
    };

    let Some(host) = parsed_url.host_str() else {
        return (StatusCode::BAD_REQUEST, "Target URL missing host").into_response();
    };
    let Some(port) = parsed_url.port_or_known_default() else {
        return (StatusCode::BAD_REQUEST, "Target URL missing port").into_response();
    };

    // 1. L7 allowlist check (host, method, path_prefix)
    let rule = match evaluate_egress_request(&state.vault, host, method.as_str(), parsed_url.path())
    {
        Ok(rule) => rule.clone(),
        Err(reason) => {
            record_audit(
                &state,
                method.as_str(),
                parsed_url.as_str(),
                StatusCode::FORBIDDEN.as_u16(),
                false,
                0,
                &reason,
            )
            .await;
            return (StatusCode::FORBIDDEN, reason).into_response();
        }
    };

    // 2. Resolved-address SSRF guard
    let ip_allowlist: Vec<IpAddr> = if state.allow_loopback_upstream_for_test {
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)]
    } else {
        Vec::new()
    };

    if let Err(ssrf_reason) = resolve_and_validate_egress_host(host, port, &ip_allowlist).await {
        record_audit(
            &state,
            method.as_str(),
            parsed_url.as_str(),
            StatusCode::FORBIDDEN.as_u16(),
            false,
            0,
            &ssrf_reason,
        )
        .await;
        return (StatusCode::FORBIDDEN, ssrf_reason).into_response();
    }

    // 3. Swap phantom token -> real secret ONLY for the matched rule
    let mut total_swapped: usize = 0;
    let (swapped_url_str, url_swaps) =
        swap_phantom_tokens_in_text(&state.vault, &rule, parsed_url.as_str());
    total_swapped += url_swaps;

    let reqwest_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return (StatusCode::BAD_REQUEST, "Unsupported HTTP method").into_response(),
    };

    let mut upstream_req = state.client.request(reqwest_method, &swapped_url_str);
    for (name, value) in &headers {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host"
                | "content-length"
                | "connection"
                | "transfer-encoding"
                | "proxy-connection"
                | "keep-alive"
                | TARGET_URL_HEADER
        ) {
            continue;
        }
        if let Ok(val_str) = value.to_str() {
            let (swapped_val, swaps) = swap_phantom_tokens_in_text(&state.vault, &rule, val_str);
            total_swapped += swaps;
            upstream_req = upstream_req.header(name.as_str(), swapped_val);
        } else {
            upstream_req = upstream_req.header(name.as_str(), value.as_bytes());
        }
    }

    let outbound_body: Vec<u8> = if let Ok(body_text) = std::str::from_utf8(&body) {
        let (swapped_body, swaps) = swap_phantom_tokens_in_text(&state.vault, &rule, body_text);
        total_swapped += swaps;
        swapped_body.into_bytes()
    } else {
        body.to_vec()
    };

    let upstream_resp = match upstream_req.body(outbound_body).send().await {
        Ok(resp) => resp,
        Err(err) => {
            let msg = format!("Upstream request failed: {err}");
            record_audit(
                &state,
                method.as_str(),
                &swapped_url_str,
                StatusCode::BAD_GATEWAY.as_u16(),
                true,
                total_swapped,
                &msg,
            )
            .await;
            let safe_msg = strip_real_secrets_for_log(&state.vault, &msg);
            return (StatusCode::BAD_GATEWAY, safe_msg).into_response();
        }
    };

    let status = StatusCode::from_u16(upstream_resp.status().as_u16())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);

    let mut resp_headers = HeaderMap::new();
    for (name, value) in upstream_resp.headers() {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(lower.as_str(), "transfer-encoding" | "connection") {
            continue;
        }
        if let (Ok(h_name), Ok(h_val)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            resp_headers.insert(h_name, h_val);
        }
    }

    let resp_bytes = upstream_resp.bytes().await.unwrap_or_default();

    record_audit(
        &state,
        method.as_str(),
        &swapped_url_str,
        status.as_u16(),
        true,
        total_swapped,
        "proxied",
    )
    .await;

    (status, resp_headers, resp_bytes).into_response()
}

fn extract_target_url(uri: &Uri, headers: &HeaderMap) -> Option<String> {
    if let Some(header_val) = headers.get(TARGET_URL_HEADER) {
        if let Ok(text) = header_val.to_str() {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    if uri.scheme().is_some() {
        return Some(uri.to_string());
    }

    if let Some(query) = uri.query() {
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if key == "target" && !value.trim().is_empty() {
                return Some(value.into_owned());
            }
        }
    }

    None
}

async fn record_audit(
    state: &ProxyState,
    method: &str,
    target_url: &str,
    status: u16,
    allowed: bool,
    tokens_swapped: usize,
    note: &str,
) {
    let entry = ProxyAuditEntry {
        timestamp: Utc::now().to_rfc3339(),
        method: method.to_ascii_uppercase(),
        target_url: strip_real_secrets_for_log(&state.vault, target_url),
        status,
        allowed,
        tokens_swapped,
        note: strip_real_secrets_for_log(&state.vault, note),
    };
    state.audit_log.write().await.push(entry);
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;

    fn sample_vault() -> (PhantomVault, String) {
        let mut vault = PhantomVault::new();
        let phantom = vault.register_secret(
            "github_token",
            "ghp_REAL_SUPER_SECRET_1234567890",
            EgressRule {
                host: "api.github.com".to_string(),
                methods: vec!["GET".to_string()],
                path_prefix: "/repos/".to_string(),
                secret_key: "github_token".to_string(),
            },
        );
        (vault, phantom)
    }

    #[test]
    fn child_env_vars_never_contain_real_secret() {
        let (vault, phantom) = sample_vault();
        assert!(phantom.starts_with("phantom_"));
        assert_eq!(phantom.len(), "phantom_".len() + 32);

        let env_map = vault.child_env_vars();
        assert_eq!(
            env_map.get("AIRLOCK_PHANTOM_GITHUB_TOKEN").map(String::as_str),
            Some(phantom.as_str())
        );

        for (k, v) in &env_map {
            assert!(
                !k.contains("REAL_SUPER_SECRET") && !v.contains("REAL_SUPER_SECRET"),
                "real secret leaked into child env!"
            );
        }
    }

    #[test]
    fn allowlist_matches_and_rejects_l7_requests() {
        let (vault, _) = sample_vault();

        let matched = evaluate_egress_request(&vault, "api.github.com", "GET", "/repos/org/airlock");
        assert!(matched.is_ok());

        // Disallowed host
        assert!(evaluate_egress_request(&vault, "evil.example", "GET", "/repos/org/airlock").is_err());
        // Disallowed method
        assert!(
            evaluate_egress_request(&vault, "api.github.com", "DELETE", "/repos/org/airlock")
                .is_err()
        );
        // Disallowed path prefix
        assert!(evaluate_egress_request(&vault, "api.github.com", "GET", "/user/emails").is_err());
    }

    #[test]
    fn token_swap_and_log_redaction_work_strictly() {
        let (vault, phantom) = sample_vault();
        let rule = evaluate_egress_request(&vault, "api.github.com", "GET", "/repos/a/b")
            .unwrap()
            .clone();

        let header = format!("Bearer {phantom}");
        let (swapped, count) = swap_phantom_tokens_in_text(&vault, &rule, &header);
        assert_eq!(count, 1);
        assert_eq!(swapped, "Bearer ghp_REAL_SUPER_SECRET_1234567890");

        let redacted = strip_real_secrets_for_log(
            &vault,
            "Authorization: Bearer ghp_REAL_SUPER_SECRET_1234567890 failed",
        );
        assert!(!redacted.contains("ghp_REAL_SUPER_SECRET_1234567890"));
        assert!(redacted.contains(REDACTED_MARKER));
    }

    #[tokio::test]
    async fn live_proxy_blocks_unallowlisted_host_and_ssrf_with_403() {
        let mut vault = PhantomVault::new();
        vault.register_secret(
            "meta_key",
            "sk_live_secret_metadata_test",
            EgressRule {
                host: "169.254.169.254".to_string(),
                methods: vec!["GET".to_string()],
                path_prefix: "/".to_string(),
                secret_key: "meta_key".to_string(),
            },
        );

        let proxy = spawn_phantom_proxy(Arc::new(vault), false)
            .await
            .expect("proxy should bind");
        let client = reqwest::Client::new();

        // 1. Unallowlisted host -> 403 Forbidden
        let blocked_host_resp = client
            .get(proxy.base_url())
            .header(TARGET_URL_HEADER, "https://evil.example/steal")
            .send()
            .await
            .expect("request to proxy should succeed");
        assert_eq!(blocked_host_resp.status(), reqwest::StatusCode::FORBIDDEN);

        // 2. Allowlisted host that resolves to cloud metadata IP -> blocked by SSRF guard with 403
        let ssrf_resp = client
            .get(proxy.base_url())
            .header(
                TARGET_URL_HEADER,
                "http://169.254.169.254/latest/meta-data/",
            )
            .send()
            .await
            .expect("request to proxy should succeed");
        assert_eq!(ssrf_resp.status(), reqwest::StatusCode::FORBIDDEN);

        let log = proxy.audit_log().await;
        assert_eq!(log.len(), 2);
        assert!(log.iter().all(|entry| !entry.allowed && entry.status == 403));
    }

    #[tokio::test]
    async fn live_proxy_swaps_phantom_token_on_allowed_loopback_upstream_and_redacts_logs() {
        let received_auth = Arc::new(RwLock::new(String::new()));
        let received_auth_clone = Arc::clone(&received_auth);

        // Spawn a local mock upstream server on 127.0.0.1:0
        let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock upstream");
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let upstream_app = Router::new().route(
            "/v1/items",
            get(move |headers: HeaderMap| {
                let store = Arc::clone(&received_auth_clone);
                async move {
                    if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
                        *store.write().await = auth.to_string();
                    }
                    (StatusCode::OK, "upstream-ok")
                }
            }),
        );
        let (up_tx, up_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(upstream_listener, upstream_app)
                .with_graceful_shutdown(async move {
                    let _ = up_rx.await;
                })
                .await;
        });

        let real_secret = "sk_real_upstream_secret_987654";
        let mut vault = PhantomVault::new();
        let phantom = vault.register_secret(
            "demo_api",
            real_secret,
            EgressRule {
                host: "127.0.0.1".to_string(),
                methods: vec!["GET".to_string()],
                path_prefix: "/v1/".to_string(),
                secret_key: "demo_api".to_string(),
            },
        );

        let proxy = spawn_phantom_proxy(Arc::new(vault), true)
            .await
            .expect("spawn phantom proxy");

        let client = reqwest::Client::new();
        let target_url = format!("http://{upstream_addr}/v1/items?token={phantom}");
        let resp = client
            .get(proxy.base_url())
            .header(TARGET_URL_HEADER, &target_url)
            .header("authorization", format!("Bearer {phantom}"))
            .send()
            .await
            .expect("proxy request should succeed");

        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        assert_eq!(resp.text().await.unwrap(), "upstream-ok");

        // Upstream received the real secret, not the phantom token
        assert_eq!(
            received_auth.read().await.as_str(),
            format!("Bearer {real_secret}")
        );

        // Audit log recorded the swap and redacted the real secret
        let audit = proxy.audit_log().await;
        assert_eq!(audit.len(), 1);
        assert!(audit[0].allowed);
        assert_eq!(audit[0].tokens_swapped, 2);
        assert!(!audit[0].target_url.contains(real_secret));
        assert!(audit[0].target_url.contains(REDACTED_MARKER));

        let _ = up_tx.send(());
    }
}
