//! BP-22 Pillar 1: Kernel OS Sandbox policy, escape-target protections & resolved-address SSRF guard.

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

/// Microsoft `mxc-sdk` telemetry component path is strictly forced empty (zero telemetry).
pub const MXC_TELEMETRY_COMPONENT_PATH: &str = "";

/// Mandatory write-deny escape target patterns enforced regardless of sandbox backend.
pub const MANDATORY_ESCAPE_TARGETS: &[&str] = &[
    ".git/hooks/*",
    ".mcp.json",
    "mcp.json",
    "secrets.dpapi",
    ".bashrc",
    ".zshrc",
    "$PROFILE",
    "Microsoft.PowerShell_profile.ps1",
];

/// Workspace sandbox enforcement level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    Off,
    #[default]
    Standard,
    Kernel,
}

/// Active OS containment backend selected at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackend {
    WindowsMxc,
    LinuxLandlock,
    MacosSeatbelt,
    FallbackPathJail,
}

/// Result of checking whether a filesystem path is a protected sandbox escape target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscapeTargetCheck {
    pub path: String,
    pub blocked: bool,
    pub matched_rule: Option<String>,
}

/// Effective sandbox policy applied to child processes spawned by AirLock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub mode: SandboxMode,
    pub backend: SandboxBackend,
    pub workspace_root: Option<PathBuf>,
    pub allow_network: bool,
    pub allowed_egress_ips: Vec<IpAddr>,
    pub mxc_telemetry_component_path: String,
    pub protected_escape_targets: Vec<String>,
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self::for_workspace(SandboxMode::Standard, None)
    }
}

impl SandboxPolicy {
    /// Constructs a safe default policy for the given mode and optional workspace root.
    pub fn for_workspace(mode: SandboxMode, workspace_root: Option<PathBuf>) -> Self {
        let backend = match mode {
            SandboxMode::Kernel => detect_available_backend(),
            SandboxMode::Standard | SandboxMode::Off => SandboxBackend::FallbackPathJail,
        };

        Self {
            mode,
            backend,
            workspace_root,
            allow_network: false,
            allowed_egress_ips: Vec::new(),
            mxc_telemetry_component_path: MXC_TELEMETRY_COMPONENT_PATH.to_string(),
            protected_escape_targets: MANDATORY_ESCAPE_TARGETS
                .iter()
                .map(|entry| (*entry).to_string())
                .collect(),
        }
    }

    /// Returns environment overrides that enforce zero-telemetry sandbox behavior.
    pub fn env_overrides(&self) -> Vec<(String, String)> {
        vec![(
            "MXC_TELEMETRY_COMPONENT_PATH".to_string(),
            MXC_TELEMETRY_COMPONENT_PATH.to_string(),
        )]
    }

    /// Evaluates whether writing to `path` is denied by mandatory escape-target rules.
    pub fn check_write_target(&self, path: &Path) -> EscapeTargetCheck {
        check_escape_target(path)
    }

    /// Validates an outbound resolved IP against SSRF rules and this policy's allowlist.
    pub fn validate_egress(&self, ip: IpAddr) -> Result<(), String> {
        validate_egress_ip(ip, &self.allowed_egress_ips)
    }
}

/// Detects the strongest OS sandbox backend safely available on the current host without panicking.
///
/// Zero-telemetry invariant: `MXC_TELEMETRY_COMPONENT_PATH` is always kept empty.
pub fn detect_available_backend() -> SandboxBackend {
    debug_assert!(MXC_TELEMETRY_COMPONENT_PATH.is_empty());

    #[cfg(target_os = "windows")]
    {
        // Windows 11 Process Container (`mxc-sdk`) requires processcontainer.dll in System32.
        let system_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let process_container_dll = system_root.join("System32").join("processcontainer.dll");
        if process_container_dll.is_file() {
            return SandboxBackend::WindowsMxc;
        }
        SandboxBackend::FallbackPathJail
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(lsm) = std::fs::read_to_string("/sys/kernel/security/lsm") {
            if lsm
                .split(',')
                .any(|module| module.trim().eq_ignore_ascii_case("landlock"))
            {
                return SandboxBackend::LinuxLandlock;
            }
        }
        SandboxBackend::FallbackPathJail
    }

    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/sandbox-exec").is_file() {
            return SandboxBackend::MacosSeatbelt;
        }
        SandboxBackend::FallbackPathJail
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        SandboxBackend::FallbackPathJail
    }
}

/// Returns the matched escape-target rule if writing to `path` must be denied.
///
/// Mandatory protected targets:
/// - `.git/hooks/*`
/// - `.mcp.json`, `mcp.json`
/// - `secrets.dpapi`
/// - `.bashrc`, `.zshrc`
/// - `$PROFILE` / `Microsoft.PowerShell_profile.ps1`
pub fn is_protected_escape_target(path: &Path) -> Option<&'static str> {
    let normalized = path
        .to_string_lossy()
        .replace('\\', "/")
        .trim()
        .to_ascii_lowercase();

    if normalized.is_empty() {
        return None;
    }

    let segments: Vec<&str> = normalized
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();

    if segments.is_empty() {
        return None;
    }

    // Protect `.git/hooks` directory and any file beneath `.git/hooks/*`.
    for pair in segments.windows(2) {
        if pair[0] == ".git" && pair[1] == "hooks" {
            return Some(".git/hooks/*");
        }
    }

    let file_name = *segments.last()?;
    match file_name {
        ".mcp.json" => Some(".mcp.json"),
        "mcp.json" => Some("mcp.json"),
        "secrets.dpapi" => Some("secrets.dpapi"),
        ".bashrc" => Some(".bashrc"),
        ".zshrc" => Some(".zshrc"),
        "$profile" => Some("$PROFILE"),
        "microsoft.powershell_profile.ps1" => Some("Microsoft.PowerShell_profile.ps1"),
        _ => None,
    }
}

/// Evaluates `path` against mandatory escape-target protections and returns a structured result.
pub fn check_escape_target(path: &Path) -> EscapeTargetCheck {
    let matched = is_protected_escape_target(path);
    EscapeTargetCheck {
        path: path.to_string_lossy().into_owned(),
        blocked: matched.is_some(),
        matched_rule: matched.map(str::to_string),
    }
}

/// Validates a resolved IP address against SSRF rules unless explicitly allowlisted.
///
/// Blocks:
/// - Loopback (`127.0.0.0/8`, `::1`)
/// - Link-local & cloud metadata (`169.254.0.0/16` incl. `169.254.169.254`, `fe80::/10`)
/// - RFC1918 private networks (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`)
/// - IPv6 Unique Local Addresses (`fc00::/7`)
/// - Unspecified (`0.0.0.0`, `::`)
/// - IPv4-mapped IPv6 equivalents of any blocked IPv4 range
pub fn validate_egress_ip(ip: IpAddr, allowlist: &[IpAddr]) -> Result<(), String> {
    if allowlist.contains(&ip) {
        return Ok(());
    }

    match ip {
        IpAddr::V4(v4) => validate_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                if allowlist.contains(&IpAddr::V4(mapped_v4)) {
                    return Ok(());
                }
                return validate_ipv4(mapped_v4).map_err(|reason| {
                    format!("SSRF blocked IPv4-mapped IPv6 address {v6}: {reason}")
                });
            }
            validate_ipv6(v6)
        }
    }
}

fn validate_ipv4(v4: Ipv4Addr) -> Result<(), String> {
    if v4.is_unspecified() {
        return Err(format!("SSRF blocked unspecified IPv4 address: {v4}"));
    }
    if v4.is_loopback() {
        return Err(format!("SSRF blocked loopback IPv4 address: {v4}"));
    }
    if v4.is_link_local() {
        return Err(format!(
            "SSRF blocked link-local/metadata IPv4 address: {v4}"
        ));
    }
    if v4.is_private() {
        return Err(format!("SSRF blocked RFC1918 private IPv4 address: {v4}"));
    }
    if v4.is_broadcast() {
        return Err(format!("SSRF blocked broadcast IPv4 address: {v4}"));
    }
    if v4.is_multicast() {
        return Err(format!("SSRF blocked multicast IPv4 address: {v4}"));
    }
    Ok(())
}

fn validate_ipv6(v6: Ipv6Addr) -> Result<(), String> {
    if v6.is_unspecified() {
        return Err(format!("SSRF blocked unspecified IPv6 address: {v6}"));
    }
    if v6.is_loopback() {
        return Err(format!("SSRF blocked loopback IPv6 address: {v6}"));
    }
    let first_segment = v6.segments()[0];
    // fe80::/10 link-local
    if (first_segment & 0xffc0) == 0xfe80 {
        return Err(format!("SSRF blocked link-local IPv6 address: {v6}"));
    }
    // fc00::/7 Unique Local Address (ULA)
    if (first_segment & 0xfe00) == 0xfc00 {
        return Err(format!("SSRF blocked ULA IPv6 address: {v6}"));
    }
    if v6.is_multicast() {
        return Err(format!("SSRF blocked multicast IPv6 address: {v6}"));
    }
    Ok(())
}

/// Resolves `host:port` via DNS (or parses literal IPs) and validates every resolved IP address.
pub async fn resolve_and_validate_egress_host(
    host: &str,
    port: u16,
    allowlist: &[IpAddr],
) -> Result<Vec<SocketAddr>, String> {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.is_empty() {
        return Err("Empty egress host".to_string());
    }

    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        validate_egress_ip(ip, allowlist)?;
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let resolved: Vec<SocketAddr> = tokio::net::lookup_host((trimmed, port))
        .await
        .map_err(|err| format!("DNS resolution failed for {trimmed}:{port}: {err}"))?
        .collect();

    if resolved.is_empty() {
        return Err(format!("DNS resolution returned no addresses for {trimmed}"));
    }

    for addr in &resolved {
        validate_egress_ip(addr.ip(), allowlist)?;
    }

    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::path::Path;

    #[test]
    fn escape_targets_are_write_denied() {
        let denied_cases = [
            (".git/hooks/pre-commit", ".git/hooks/*"),
            ("repo\\.git\\hooks\\post-checkout", ".git/hooks/*"),
            ("/workspace/.git/hooks", ".git/hooks/*"),
            ("/workspace/.mcp.json", ".mcp.json"),
            ("C:\\project\\mcp.json", "mcp.json"),
            (
                "C:\\Users\\dev\\.smart-tauri-hub\\secrets.dpapi",
                "secrets.dpapi",
            ),
            ("/home/dev/.bashrc", ".bashrc"),
            ("/Users/dev/.zshrc", ".zshrc"),
            ("$PROFILE", "$PROFILE"),
            (
                "C:\\Users\\dev\\Documents\\PowerShell\\Microsoft.PowerShell_profile.ps1",
                "Microsoft.PowerShell_profile.ps1",
            ),
        ];

        for (path_str, expected_rule) in denied_cases {
            let check = check_escape_target(Path::new(path_str));
            assert!(
                check.blocked,
                "expected path `{path_str}` to be blocked as escape target"
            );
            assert_eq!(check.matched_rule.as_deref(), Some(expected_rule));
        }

        let allowed_cases = [
            "src-tauri/src/os_sandbox.rs",
            "docs/mcp_notes.md",
            ".git/config.example",
            "scripts/setup_bashrc_help.txt",
        ];

        for path_str in allowed_cases {
            let check = check_escape_target(Path::new(path_str));
            assert!(
                !check.blocked,
                "expected normal path `{path_str}` not to be blocked"
            );
            assert_eq!(check.matched_rule, None);
        }
    }

    #[test]
    fn ssrf_blocks_private_loopback_metadata_ula_and_unspecified_ips() {
        let blocked_ips: Vec<IpAddr> = vec![
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(127, 255, 255, 254)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 1, 2)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(172, 31, 255, 254)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
            IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            "fe80::1".parse().unwrap(),
            "fc00::1".parse().unwrap(),
            "fd12:3456:789a::1".parse().unwrap(),
            "::ffff:127.0.0.1".parse().unwrap(),
            "::ffff:169.254.169.254".parse().unwrap(),
        ];

        for ip in blocked_ips {
            assert!(
                validate_egress_ip(ip, &[]).is_err(),
                "expected IP `{ip}` to be blocked by SSRF guard"
            );
        }
    }

    #[test]
    fn ssrf_allows_public_and_explicitly_allowlisted_ips() {
        let public_ips: Vec<IpAddr> = vec![
            IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
            IpAddr::V4(Ipv4Addr::new(140, 82, 121, 6)),
            "2606:4700:4700::1111".parse().unwrap(),
        ];

        for ip in public_ips {
            assert!(
                validate_egress_ip(ip, &[]).is_ok(),
                "expected public IP `{ip}` to be allowed"
            );
        }

        let loopback_v4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let metadata_ip = IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254));
        assert!(validate_egress_ip(loopback_v4, &[loopback_v4]).is_ok());
        assert!(validate_egress_ip(metadata_ip, &[loopback_v4]).is_err());
    }

    #[test]
    fn backend_detection_and_default_policy_are_safe_and_zero_telemetry() {
        let detected = detect_available_backend();
        assert!(matches!(
            detected,
            SandboxBackend::WindowsMxc
                | SandboxBackend::LinuxLandlock
                | SandboxBackend::MacosSeatbelt
                | SandboxBackend::FallbackPathJail
        ));

        let policy = SandboxPolicy::default();
        assert_eq!(policy.mode, SandboxMode::Standard);
        assert_eq!(policy.backend, SandboxBackend::FallbackPathJail);
        assert!(!policy.allow_network);
        assert!(policy.mxc_telemetry_component_path.is_empty());
        assert_eq!(MXC_TELEMETRY_COMPONENT_PATH, "");
        assert!(policy
            .env_overrides()
            .iter()
            .any(|(k, v)| k == "MXC_TELEMETRY_COMPONENT_PATH" && v.is_empty()));

        let mode_json = serde_json::to_string(&SandboxMode::Kernel).unwrap();
        assert_eq!(mode_json, "\"kernel\"");
    }
}
