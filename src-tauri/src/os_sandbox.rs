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

    /// Convenience alias for `check_write_target` accepting any `AsRef<Path>`.
    pub fn check_escape_target(&self, path: impl AsRef<Path>) -> EscapeTargetCheck {
        check_escape_target(path.as_ref())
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

/// Returns true if an environment variable name looks like a sensitive host secret
/// that should be stripped from sandboxed child processes unless explicitly allowlisted.
pub fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }
    if matches!(
        upper.as_str(),
        "GITHUB_TOKEN"
            | "GH_TOKEN"
            | "NPM_TOKEN"
            | "CARGO_REGISTRY_TOKEN"
            | "PYPI_TOKEN"
            | "DATABASE_URL"
    ) {
        return true;
    }
    const SENSITIVE_PREFIXES: &[&str] = &[
        "AWS_",
        "OPENAI_",
        "ANTHROPIC_",
        "GEMINI_",
        "AZURE_OPENAI_",
        "STRIPE_",
        "SLACK_",
    ];
    if SENSITIVE_PREFIXES.iter().any(|p| upper.starts_with(p)) {
        return true;
    }
    const SENSITIVE_SUFFIXES: &[&str] = &["_KEY", "_TOKEN", "_SECRET", "_PASSWORD", "_API_KEY"];
    SENSITIVE_SUFFIXES.iter().any(|s| upper.ends_with(s))
}

/// Strips sensitive host environment variables from a child `Command` (unless allowlisted)
/// and forces `MXC_TELEMETRY_COMPONENT_PATH=""` (zero telemetry).
pub fn apply_child_env_sanitization(
    cmd: &mut tokio::process::Command,
    allowlist: &[String],
) -> usize {
    let mut stripped = 0usize;
    for (k, _) in std::env::vars_os() {
        let key_str = k.to_string_lossy();
        if is_sensitive_env_key(&key_str)
            && !allowlist.iter().any(|a| a.eq_ignore_ascii_case(&key_str))
        {
            cmd.env_remove(&k);
            stripped += 1;
        }
    }
    cmd.env("MXC_TELEMETRY_COMPONENT_PATH", MXC_TELEMETRY_COMPONENT_PATH);
    stripped
}

/// Pre-execution guard that scans shell command arguments/tokens for references to
/// `MANDATORY_ESCAPE_TARGETS` (e.g. `.git/hooks/*`, `.mcp.json`, `secrets.dpapi`, `$PROFILE`).
pub fn validate_command_escape_targets(command: &str) -> Result<(), String> {
    for raw_tok in command.split_whitespace() {
        let cleaned = raw_tok
            .trim_matches(|c: char| matches!(c, '"' | '\'' | ';' | ',' | '(' | ')' | '>' | '<' | '|'));
        if cleaned.is_empty() {
            continue;
        }
        let candidate = cleaned
            .rsplit_once('=')
            .map(|(_, rhs)| rhs)
            .unwrap_or(cleaned)
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '>' | '<'));
        if candidate.is_empty() {
            continue;
        }
        if let Some(rule) = is_protected_escape_target(Path::new(candidate)) {
            return Err(format!(
                "OS Sandbox Escape-Target Guard memblokir perintah yang menyentuh target terlindungi '{rule}' (token: '{candidate}')."
            ));
        }
    }
    Ok(())
}

/// OS-level process tree containment guard (Tier 2.1).
///
/// On Windows, wraps a Win32 Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
/// (+ optional active-process and job-memory caps) so dropping the guard guarantees zero
/// orphan child/grandchild processes. On Unix, process-group cleanup (`killpg`) is handled
/// by `process_util::configure_child_process_group`.
pub struct ProcessContainmentGuard {
    #[cfg(target_os = "windows")]
    job_handle: isize,
}

#[cfg(target_os = "windows")]
mod win_job {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    pub type Handle = isize;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0000_0008;
    const JOB_OBJECT_LIMIT_JOB_MEMORY: u32 = 0x0000_0200;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const PROCESS_SET_QUOTA: u32 = 0x0100;
    const PROCESS_TERMINATE: u32 = 0x0001;

    #[repr(C)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> Handle;
        fn SetInformationJobObject(
            h_job: Handle,
            job_object_information_class: u32,
            lp_job_object_information: *const c_void,
            cb_job_object_information_length: u32,
        ) -> i32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32)
            -> Handle;
        fn AssignProcessToJobObject(h_job: Handle, h_process: Handle) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
    }

    pub fn create_job(max_memory_mb: Option<u64>, max_processes: Option<u32>) -> Option<Handle> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job == 0 {
                return None;
            }
            let mut info: JobObjectExtendedLimitInformation = zeroed();
            let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if let Some(procs) = max_processes.filter(|&p| p > 0) {
                flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                info.basic_limit_information.active_process_limit = procs;
            }
            if let Some(mb) = max_memory_mb.filter(|&m| m >= 64) {
                if let Some(bytes) = (mb as usize).checked_mul(1024 * 1024) {
                    flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
                    info.job_memory_limit = bytes;
                }
            }
            info.basic_limit_information.limit_flags = flags;

            let ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &info as *const _ as *const c_void,
                size_of::<JobObjectExtendedLimitInformation>() as u32,
            );
            if ok == 0 {
                // Fail-open fallback: retry with KILL_ON_JOB_CLOSE only (nested job compatibility)
                let mut minimal: JobObjectExtendedLimitInformation = zeroed();
                minimal.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok_min = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    &minimal as *const _ as *const c_void,
                    size_of::<JobObjectExtendedLimitInformation>() as u32,
                );
                if ok_min == 0 {
                    let _ = CloseHandle(job);
                    return None;
                }
            }
            Some(job)
        }
    }

    pub fn assign_pid(job: Handle, pid: u32) -> bool {
        if job == 0 || pid == 0 {
            return false;
        }
        unsafe {
            let proc_handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc_handle == 0 {
                return false;
            }
            let assigned = AssignProcessToJobObject(job, proc_handle) != 0;
            let _ = CloseHandle(proc_handle);
            assigned
        }
    }

    pub fn close_handle(handle: Handle) {
        if handle != 0 {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ProcessContainmentGuard {
    fn drop(&mut self) {
        win_job::close_handle(self.job_handle);
        self.job_handle = 0;
    }
}

/// Attaches a spawned child process (by PID) to an OS-level containment guard.
/// Always fail-open: returns `None` if OS job assignment is unsupported or process already exited.
pub fn attach_child_containment(
    pid: Option<u32>,
    max_memory_mb: Option<u64>,
    max_processes: Option<u32>,
) -> Option<ProcessContainmentGuard> {
    #[cfg(target_os = "windows")]
    {
        let pid = pid?;
        let job = win_job::create_job(max_memory_mb, max_processes)?;
        if win_job::assign_pid(job, pid) {
            Some(ProcessContainmentGuard { job_handle: job })
        } else {
            win_job::close_handle(job);
            None
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (pid, max_memory_mb, max_processes);
        Some(ProcessContainmentGuard {})
    }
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

    #[test]
    fn sensitive_env_keys_and_command_escape_targets_are_guarded() {
        assert!(is_sensitive_env_key("OPENAI_API_KEY"));
        assert!(is_sensitive_env_key("GITHUB_TOKEN"));
        assert!(is_sensitive_env_key("AWS_SECRET_ACCESS_KEY"));
        assert!(is_sensitive_env_key("MY_CUSTOM_SECRET"));
        assert!(!is_sensitive_env_key("PATH"));
        assert!(!is_sensitive_env_key("CARGO_HOME"));
        assert!(!is_sensitive_env_key("RUST_LOG"));

        assert!(validate_command_escape_targets("cargo test --lib").is_ok());
        assert!(validate_command_escape_targets("echo hi > .git/hooks/pre-commit").is_err());
        assert!(validate_command_escape_targets("cat .mcp.json").is_err());
        assert!(validate_command_escape_targets("type secrets.dpapi").is_err());
        assert!(validate_command_escape_targets("echo x >> $PROFILE").is_err());
    }

    #[test]
    fn process_containment_guard_fail_open_on_missing_pid() {
        assert!(
            attach_child_containment(None, Some(2048), Some(64)).is_none()
                || cfg!(not(target_os = "windows"))
        );
    }
}
