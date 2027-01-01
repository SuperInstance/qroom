//! Reading the machine the kernel woke up on. A prior says what a UNO Q
//! *should* have; a probe says what *this* one has. Nothing here invents a
//! number: a file that cannot be read leaves the field unknown.

use std::path::Path;

use qroom_core::board::{self, BoardProfile, Source};
use qroom_core::cap::{Cap, Caps};
use qroom_core::time;
use qroom_core::vitality::probe_linux;
use qroom_core::vitality::Vitality;

/// Read one file to a string, trimmed, or `None`.
pub fn read_trimmed(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().trim_matches('\0').to_string())
        .filter(|s| !s.is_empty())
}

/// The device tree's `model` and `compatible` strings, if there is a device
/// tree (there is not, on a PC or in most containers).
pub fn device_tree() -> (String, String) {
    let model = read_trimmed("/proc/device-tree/model").unwrap_or_default();
    // `compatible` is NUL-separated; keep it as a comma list.
    let compat = std::fs::read_to_string("/proc/device-tree/compatible")
        .unwrap_or_default()
        .split('\0')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    (model, compat)
}

/// RAM visible to Linux, in MB.
pub fn mem_total_mb() -> Option<u32> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb = text
        .lines()
        .find(|l| l.starts_with("MemTotal:"))?
        .split_whitespace()
        .nth(1)?
        .parse::<u64>()
        .ok()?;
    Some((kb / 1024) as u32)
}

/// Sum of the sizes of whole disks (not partitions) under `/sys/block`, in MB.
pub fn storage_mb() -> Option<u32> {
    let block = Path::new("/sys/block");
    let mut total: u64 = 0;
    let mut seen = false;
    for entry in std::fs::read_dir(block).ok()?.flatten() {
        let name = entry.file_name();
        let n = name.to_string_lossy();
        if n.starts_with("loop")
            || n.starts_with("zram")
            || n.starts_with("ram")
            || n.contains("boot")
            || n.contains("rpmb")
        {
            continue;
        }
        // A missing `partition` file means this entry is a whole disk.
        // The attached UNO Q exposes `mmcblk0` with a size and no
        // `partition` file; treating that absence as a partition left
        // storage unknown.
        let is_partition = read_trimmed(&format!("/sys/block/{}/partition", n))
            .map(|p| p != "0")
            .unwrap_or(false);
        if is_partition {
            continue;
        }
        if let Some(sectors) = read_trimmed(&format!("/sys/block/{}/size", name.to_string_lossy()))
            .and_then(|s| s.parse::<u64>().ok())
        {
            total += sectors * 512;
            seen = true;
        }
    }
    seen.then_some((total / (1024 * 1024)) as u32)
}

/// The distribution name from `/etc/os-release`.
pub fn os_release() -> Option<String> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    text.lines()
        .find(|l| l.starts_with("PRETTY_NAME="))
        .map(|l| l["PRETTY_NAME=".len()..].trim_matches('"').to_string())
}

/// Which of the languages the kernel knows about have a compiler or
/// interpreter on this machine, by looking in `PATH`.
pub fn detect_toolchains() -> Vec<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path).collect();
    let found = |bin: &str| {
        dirs.iter().any(|d| {
            let full = d.join(bin);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::metadata(&full)
                    .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                full.is_file()
            }
        })
    };
    [
        ("c", "gcc"),
        ("cpp", "g++"),
        ("python", "python3"),
        ("rust", "rustc"),
    ]
    .iter()
    .filter(|(_, bin)| found(bin))
    .map(|(lang, _)| lang.to_string())
    .collect()
}

/// The Linux user-space name for this machine's architecture, as the kernel
/// spells it (`aarch64`, `x86_64`).
pub fn arch() -> String {
    match std::env::consts::ARCH {
        "aarch64" => "aarch64".into(),
        "x86_64" => "x86_64".into(),
        "arm" => "armv7l".into(),
        other => other.into(),
    }
}

/// Probe this machine and return its profile: the prior for the identified
/// Q board (if the device tree names one), corrected by what Linux can see.
pub fn probe() -> BoardProfile {
    let arch = arch();
    let (model, compat) = device_tree();
    let mut p = board::classify(&model, &compat)
        .and_then(board::prior)
        .unwrap_or_else(|| BoardProfile::unknown(&arch));
    p.source = Source::Probed;
    p.arch = arch;
    p.ram_mb = mem_total_mb();
    p.storage_mb = storage_mb();
    if let Some(os) = os_release() {
        p.os = Some(os.clone());
        if os.to_ascii_lowercase().contains("ubuntu") {
            p.caps = Caps(
                p.caps
                    .0
                    .iter()
                    .copied()
                    .filter(|c| *c != Cap::Debian)
                    .collect(),
            );
            p.caps.insert(Cap::Ubuntu);
        } else if os.to_ascii_lowercase().contains("debian") {
            p.caps = Caps(
                p.caps
                    .0
                    .iter()
                    .copied()
                    .filter(|c| *c != Cap::Ubuntu)
                    .collect(),
            );
            p.caps.insert(Cap::Debian);
        }
    }
    // A toolchain the prior claims but PATH does not have is dropped: the
    // probe wins over the prior.
    let seen = detect_toolchains();
    for (c, lang) in [
        (Cap::ToolchainC, "c"),
        (Cap::ToolchainCpp, "cpp"),
        (Cap::ToolchainPython, "python"),
        (Cap::ToolchainRust, "rust"),
    ] {
        if !seen.iter().any(|s| s == lang) && p.caps.has(c) {
            p.caps = Caps(p.caps.0.iter().copied().filter(|x| *x != c).collect());
        }
    }
    p.toolchains = seen;
    p.probed_at = Some(time::iso8601_utc(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    ));
    p
}

/// The machine's vitality, through the Linux counters.
pub fn probe_vitality() -> Option<Vitality> {
    probe_linux()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_reports_what_linux_sees_nothing_more() {
        let p = probe();
        assert_eq!(p.source, Source::Probed);
        assert!(p.arch == "x86_64" || p.arch == "aarch64");
        assert!(p.probed_at.is_some());
        // In a container there is no device tree, so the board is unknown and
        // the prior's MCU is not invented.
        if device_tree().0.is_empty() {
            assert_eq!(p.model, "unknown");
            assert_eq!(p.mcu, None);
            assert!(
                p.caps.is_empty()
                    || p.caps.iter().all(|c| matches!(
                        c,
                        Cap::ToolchainC
                            | Cap::ToolchainCpp
                            | Cap::ToolchainPython
                            | Cap::ToolchainRust
                            | Cap::Debian
                            | Cap::Ubuntu
                    ))
            );
        }
        let mem = mem_total_mb();
        assert_eq!(p.ram_mb, mem);
        if let Some(m) = mem {
            assert!(m > 0);
        }
        let _ = storage_mb();
        let _ = os_release();
        assert!(
            detect_toolchains().contains(&"python".to_string()),
            "python3 is on PATH in this sandbox"
        );
        assert!(p.toolchains.iter().find(|t| *t == "python").is_some());
        assert_eq!(p.to_json().get("source").unwrap().as_str(), Some("probed"));
        assert!(probe_vitality().is_some());
    }

    #[test]
    fn helpers_are_honest_about_missing_files() {
        assert_eq!(read_trimmed("/nonexistent/file"), None);
        assert_eq!(
            read_trimmed("/proc/self/status").map(|s| !s.is_empty()),
            Some(true)
        );
        assert!(!board::classify(&device_tree().0, &device_tree().1).is_some());
        assert_eq!(arch(), std::env::consts::ARCH);
    }
}
