//! Hardware performance tier detection for AirLock low-end containment (Blueprint 32).
//!
//! Detects logical CPU count and total physical RAM without adding external crates,
//! automatically selecting `PerfTier::Eco` on constrained machines (`<= 2` logical CPUs
//! or `<= 8192` MB RAM) and `PerfTier::Standard` otherwise.

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PerfTier {
    Eco,
    Standard,
}

impl PerfTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eco => "eco",
            Self::Standard => "standard",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "eco" => Some(Self::Eco),
            "standard" => Some(Self::Standard),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProfile {
    pub logical_cpus: usize,
    pub total_ram_mb: u64,
    pub tier: PerfTier,
}

static CACHED_PROFILE: OnceLock<SystemProfile> = OnceLock::new();

impl SystemProfile {
    /// Returns the process-wide cached hardware profile, detecting it once on first call.
    pub fn current() -> Self {
        *CACHED_PROFILE.get_or_init(Self::detect)
    }

    /// Detects host CPU count and physical RAM and classifies the performance tier.
    /// Honors an explicit `AIRLOCK_PERF_TIER` environment override (`eco` | `standard`) if set.
    pub fn detect() -> Self {
        let logical_cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2);
        let total_ram_mb = detect_total_ram_mb();
        let mut profile = Self::from_specs(logical_cpus, total_ram_mb);
        if let Ok(raw) = std::env::var("AIRLOCK_PERF_TIER") {
            if let Some(override_tier) = PerfTier::parse(&raw) {
                profile.tier = override_tier;
            }
        }
        profile
    }

    /// Classifies a `SystemProfile` from explicit CPU and RAM measurements.
    pub fn from_specs(logical_cpus: usize, total_ram_mb: u64) -> Self {
        let tier = if logical_cpus <= 2 || total_ram_mb <= 8192 {
            PerfTier::Eco
        } else {
            PerfTier::Standard
        };
        Self {
            logical_cpus,
            total_ram_mb,
            tier,
        }
    }

    pub fn is_eco(&self) -> bool {
        self.tier == PerfTier::Eco
    }

    pub fn as_str(&self) -> &'static str {
        self.tier.as_str()
    }

    /// Maximum concurrently active LSP servers before LRU eviction.
    pub fn max_active_lsp_servers(&self) -> usize {
        match self.tier {
            PerfTier::Eco => 1,
            PerfTier::Standard => 2,
        }
    }

    /// Idle duration (in seconds) before an unused LSP server is reaped.
    pub fn lsp_idle_timeout_secs(&self) -> u64 {
        match self.tier {
            PerfTier::Eco => 120,
            PerfTier::Standard => 300,
        }
    }

    /// OS Job Object memory cap (in MB) for spawned child processes and jobs.
    pub fn max_job_memory_mb(&self) -> u64 {
        match self.tier {
            PerfTier::Eco => 768,
            PerfTier::Standard => 2048,
        }
    }

    /// Maximum resident heavy stdio downstream MCP processes before LRU eviction.
    pub fn max_resident_heavy_mcps(&self) -> usize {
        match self.tier {
            PerfTier::Eco => 1,
            PerfTier::Standard => 3,
        }
    }
}

#[cfg(target_os = "windows")]
fn detect_total_ram_mb() -> u64 {
    use std::mem::{size_of, zeroed};

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }

    unsafe {
        let mut status: MemoryStatusEx = zeroed();
        status.dw_length = size_of::<MemoryStatusEx>() as u32;
        if GlobalMemoryStatusEx(&mut status) != 0 && status.ull_total_phys > 0 {
            return status.ull_total_phys / (1024 * 1024);
        }
    }
    8192
}

#[cfg(target_os = "linux")]
fn detect_total_ram_mb() -> u64 {
    if let Ok(content) = std::fs::read_to_string("/proc/meminfo") {
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                if let Some(kb_str) = rest.split_whitespace().next() {
                    if let Ok(kb) = kb_str.parse::<u64>() {
                        return kb / 1024;
                    }
                }
            }
        }
    }
    8192
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn detect_total_ram_mb() -> u64 {
    16384
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eco_tier_triggers_on_low_cpu_or_low_ram() {
        let low_cpu = SystemProfile::from_specs(2, 16384);
        assert_eq!(low_cpu.tier, PerfTier::Eco);
        assert_eq!(low_cpu.as_str(), "eco");
        assert_eq!(low_cpu.max_active_lsp_servers(), 1);
        assert_eq!(low_cpu.lsp_idle_timeout_secs(), 120);
        assert_eq!(low_cpu.max_job_memory_mb(), 768);
        assert_eq!(low_cpu.max_resident_heavy_mcps(), 1);

        let low_ram = SystemProfile::from_specs(8, 8192);
        assert_eq!(low_ram.tier, PerfTier::Eco);
        assert_eq!(low_ram.as_str(), "eco");

        let celeron = SystemProfile::from_specs(2, 4096);
        assert_eq!(celeron.tier, PerfTier::Eco);
        assert!(celeron.is_eco());
    }

    #[test]
    fn standard_tier_triggers_above_thresholds() {
        let std_prof = SystemProfile::from_specs(4, 16384);
        assert_eq!(std_prof.tier, PerfTier::Standard);
        assert_eq!(std_prof.as_str(), "standard");
        assert!(!std_prof.is_eco());
        assert_eq!(std_prof.max_active_lsp_servers(), 2);
        assert_eq!(std_prof.lsp_idle_timeout_secs(), 300);
        assert_eq!(std_prof.max_job_memory_mb(), 2048);
        assert_eq!(std_prof.max_resident_heavy_mcps(), 3);
    }
}
