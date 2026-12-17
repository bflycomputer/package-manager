use std::{collections::BTreeMap, fs, path::Path, process::Command, thread};

use anyhow::{anyhow, bail, Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootTrialStatus {
    NotRequired,
    Armed,
    Skipped(String),
    Failed(String),
}

impl Default for BootTrialStatus {
    fn default() -> Self {
        Self::NotRequired
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub restart_required: bool,
    pub restart_detection_error: Option<String>,
    pub failures: Vec<String>,
    pub boot_trial: BootTrialStatus,
}

impl UpdateOutcome {
    pub fn ok(&self) -> bool {
        self.failures.is_empty() && self.restart_detection_error.is_none()
    }
}

fn parse_checkupdates(exit_code: Option<i32>, stdout: &str, stderr: &str) -> Result<bool> {
    match exit_code {
        Some(0) => Ok(stdout.lines().any(|line| !line.trim().is_empty())),
        Some(2) => Ok(false),
        _ => bail!(
            "checkupdates failed ({}): {}",
            exit_code
                .map(|code| format!("exit status {}", code))
                .unwrap_or_else(|| "terminated by signal".to_string()),
            stderr.trim()
        ),
    }
}

pub fn updates_available() -> Result<bool> {
    let output = Command::new("checkupdates")
        .output()
        .context("running checkupdates")?;
    parse_checkupdates(
        output.status.code(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

pub fn update() -> UpdateOutcome {
    let before = snapshot_critical_packages();
    let (paru, flatpak, nix) = thread::scope(|scope| {
        let paru = scope.spawn(|| crate::paru::update().and_then(|()| crate::nix::update_gpu()));
        let flatpak = crate::flatpak::update();
        let nix = crate::nix::update();
        let paru = paru
            .join()
            .unwrap_or_else(|_| Err(anyhow!("Paru update worker panicked")));
        (paru, flatpak, nix)
    });
    let after = snapshot_critical_packages();
    let tx_restart = resolve_tx_restart(before, after);

    finish_update_with_tx(
        [("Paru", paru), ("Flatpak", flatpak), ("Nix", nix)],
        tx_restart,
        restart_recommended,
        arm_boot_trial,
    )
}

#[cfg(test)]
fn finish_update(
    results: impl IntoIterator<Item = (&'static str, Result<()>)>,
    detect_restart: impl FnOnce() -> Result<bool>,
    arm_trial: impl FnOnce() -> BootTrialStatus,
) -> UpdateOutcome {
    finish_update_with_tx(results, Ok(false), detect_restart, arm_trial)
}

/// Combine provider results with authoritative transaction metadata and runtime
/// restart detection. A failed provider must never suppress restart detection
/// or trial-boot arming for updates that already succeeded, and a failed package
/// snapshot must never silently look like an unchanged package set.
fn finish_update_with_tx(
    results: impl IntoIterator<Item = (&'static str, Result<()>)>,
    tx_restart: Result<bool>,
    detect_restart: impl FnOnce() -> Result<bool>,
    arm_trial: impl FnOnce() -> BootTrialStatus,
) -> UpdateOutcome {
    let failures: Vec<String> = results
        .into_iter()
        .filter_map(|(source, result)| Some(format!("{source} update failed: {:#}", result.err()?)))
        .collect();
    let (restart_required, restart_detection_error) = match tx_restart {
        Ok(true) => (true, None),
        Ok(false) => match detect_restart() {
            Ok(restart) => (restart, None),
            Err(error) => (false, Some(format!("{error:#}"))),
        },
        Err(tx_error) => match detect_restart() {
            Ok(true) => (true, None),
            Ok(false) => (false, Some(format!("{tx_error:#}"))),
            Err(rt_error) => (false, Some(format!("{tx_error:#}; {rt_error:#}"))),
        },
    };
    let boot_trial = if restart_required {
        arm_trial()
    } else {
        BootTrialStatus::NotRequired
    };
    UpdateOutcome {
        restart_required,
        restart_detection_error,
        failures,
        boot_trial,
    }
}

fn is_restart_critical_package(name: &str) -> bool {
    if matches!(
        name,
        "linux" | "nvidia" | "dkms" | "mkinitcpio" | "grub" | "amd-ucode" | "intel-ucode"
    ) {
        return true;
    }
    if name.starts_with("linux-")
        && name != "linux-firmware"
        && !name.starts_with("linux-firmware-")
        && !name.starts_with("linux-tools")
        && name != "linux-pam"
        && name != "linux-atm"
        && !name.ends_with("-headers")
        && !name.ends_with("-docs")
        && !name.ends_with("-api-headers")
    {
        return true;
    }
    name.starts_with("nvidia-") || name.starts_with("lib32-nvidia-")
}

fn parse_pacman_q_critical(stdout: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(name), Some(version)) = (parts.next(), parts.next()) {
            if is_restart_critical_package(name) {
                map.insert(name.to_string(), version.to_string());
            }
        }
    }
    map
}

fn snapshot_critical_packages() -> Result<BTreeMap<String, String>> {
    let output = Command::new("pacman")
        .arg("-Q")
        .output()
        .context("running pacman -Q for restart detection")?;
    if !output.status.success() {
        bail!(
            "pacman -Q failed ({}): {}",
            output
                .status
                .code()
                .map(|code| format!("exit status {code}"))
                .unwrap_or_else(|| "terminated by signal".to_string()),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(parse_pacman_q_critical(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

fn resolve_tx_restart(
    before: Result<BTreeMap<String, String>>,
    after: Result<BTreeMap<String, String>>,
) -> Result<bool> {
    let before = before.context("before-update package snapshot")?;
    let after = after.context("after-update package snapshot")?;
    Ok(critical_packages_changed(&before, &after))
}

fn critical_packages_changed(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> bool {
    before != after
}

const POND_BOOT_BLESS: &str = "/usr/bin/pond-boot-bless";
const POND_GRUBENV: &str = "/boot/efi/EFI/pond/grubenv";
const EFI_FIRMWARE: &str = "/sys/firmware/efi";

/// Arm the next boot as a trial run after a restart is recommended.
/// Never fail the update if arming is unavailable or fails, but always report
/// whether rollback protection is active.
fn arm_boot_trial() -> BootTrialStatus {
    arm_boot_trial_with(
        Path::new(EFI_FIRMWARE),
        Path::new(POND_BOOT_BLESS),
        Path::new(POND_GRUBENV),
        run_arm_command,
    )
}

fn arm_boot_trial_with(
    efi_dir: &Path,
    helper: &Path,
    grubenv: &Path,
    run: impl FnOnce() -> Result<(), String>,
) -> BootTrialStatus {
    if !efi_dir.exists() {
        return BootTrialStatus::Skipped("system is not booted in UEFI mode".to_string());
    }
    if !helper.is_file() {
        return BootTrialStatus::Skipped(format!("{} is not installed", helper.display()));
    }
    if !grubenv.is_file() {
        return BootTrialStatus::Skipped(format!(
            "boot environment block {} is missing",
            grubenv.display()
        ));
    }

    match run() {
        Ok(()) => BootTrialStatus::Armed,
        Err(error) => BootTrialStatus::Failed(error),
    }
}

fn run_arm_command() -> Result<(), String> {
    match Command::new("pkexec")
        .args(["pm-root", "pond-boot-bless", "arm-auto"])
        .output()
    {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(if stderr.trim().is_empty() {
                format!(
                    "pkexec pm-root pond-boot-bless arm-auto failed ({})",
                    output.status
                )
            } else {
                format!(
                    "pkexec pm-root pond-boot-bless arm-auto failed ({}): {}",
                    output.status,
                    stderr.trim()
                )
            })
        }
        Err(err) => Err(format!(
            "could not run pkexec pm-root pond-boot-bless arm-auto: {err}"
        )),
    }
}

fn valid_kver(kver: &str) -> bool {
    !kver.is_empty() && !kver.contains('/') && kver != "." && kver != ".."
}

fn nvidia_userspace_versions(root: &Path) -> Vec<String> {
    const PREFIXES: [&str; 3] = [
        "libnvidia-glcore.so.",
        "libGLX_nvidia.so.",
        "libnvidia-ml.so.",
    ];
    let lib_dirs = [root.join("usr/lib"), root.join("usr/lib64")];
    let mut versions = Vec::new();
    for dir in lib_dirs {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            for prefix in PREFIXES {
                if let Some(version) = name.strip_prefix(prefix) {
                    if version.contains('.') {
                        versions.push(version.to_string());
                    }
                }
            }
        }
    }
    versions.sort();
    versions.dedup();
    versions
}

fn nvidia_gpu_present(root: &Path) -> bool {
    !nvidia_gpu_devices(root).is_empty()
}

fn nvidia_gpu_devices(root: &Path) -> Vec<std::path::PathBuf> {
    let devices = root.join("sys/bus/pci/devices");
    let entries = match fs::read_dir(&devices) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let device = entry.path();
        let vendor = fs::read_to_string(device.join("vendor")).unwrap_or_default();
        if !vendor.trim().eq_ignore_ascii_case("0x10de") {
            continue;
        }
        let class = fs::read_to_string(device.join("class")).unwrap_or_default();
        if class.trim().starts_with("0x03") {
            found.push(device);
        }
    }
    found
}

/// True when every NVIDIA display/3D GPU is bound to the nouveau driver.
fn nvidia_gpu_uses_nouveau(root: &Path) -> bool {
    let devices = nvidia_gpu_devices(root);
    if devices.is_empty() {
        return false;
    }
    devices.iter().all(|device| {
        fs::read_link(device.join("driver"))
            .ok()
            .and_then(|target| {
                target
                    .file_name()
                    .map(|name| name.to_string_lossy() == "nouveau")
            })
            .unwrap_or(false)
    })
}

fn cmdline_blacklists_nvidia(cmdline: &str) -> bool {
    const PREFIXES: [&str; 3] = [
        "module_blacklist=",
        "modprobe.blacklist=",
        "rd.driver.blacklist=",
    ];
    cmdline.split_whitespace().any(|arg| {
        PREFIXES.iter().any(|prefix| {
            arg.strip_prefix(prefix)
                .is_some_and(|list| list.split(',').any(|module| module.trim() == "nvidia"))
        })
    })
}

fn modprobe_line_disables_nvidia(line: &str) -> bool {
    let line = line.split('#').next().unwrap_or("").trim();
    let tokens: Vec<&str> = line.split_whitespace().collect();
    match tokens.as_slice() {
        ["blacklist", module] if *module == "nvidia" => true,
        ["alias", module, alias] if *module == "nvidia" && *alias == "off" => true,
        ["install", module, command, ..] if *module == "nvidia" => matches!(
            *command,
            "/bin/false" | "/usr/bin/false" | "/bin/true" | "/usr/bin/true"
        ),
        _ => false,
    }
}

fn effective_modprobe_conf_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut seen = std::collections::BTreeSet::new();
    let mut files = Vec::new();
    for rel_dir in [
        "etc/modprobe.d",
        "run/modprobe.d",
        "usr/local/lib/modprobe.d",
        "usr/lib/modprobe.d",
    ] {
        let entries = match fs::read_dir(root.join(rel_dir)) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut dir_entries: Vec<_> = entries.flatten().collect();
        dir_entries.sort_by_key(|entry| entry.file_name());
        for entry in dir_entries {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("conf") {
                continue;
            }
            if !seen.insert(entry.file_name()) {
                continue;
            }
            files.push(path);
        }
    }
    files
}

fn nvidia_explicitly_disabled(root: &Path) -> bool {
    if let Ok(cmdline) = fs::read_to_string(root.join("proc/cmdline")) {
        if cmdline_blacklists_nvidia(&cmdline) {
            return true;
        }
    }
    for path in effective_modprobe_conf_files(root) {
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        if content.lines().any(modprobe_line_disables_nvidia) {
            return true;
        }
    }
    false
}

/// True when NVIDIA is intentionally inactive:
/// - no NVIDIA display/3D GPU is present,
/// - NVIDIA is explicitly disabled on the kernel command line or in
///   modprobe.d, or
/// - every NVIDIA GPU is bound to the nouveau driver.
///
/// A missing nvidia.ko is not enough to call the configuration intentionally
/// inactive: it can also mean the kernel module failed to build or install
/// for the running kernel.
///
/// Keep this policy in sync with pond-boot-bless `src/health.rs`.
fn nvidia_intentionally_inactive(root: &Path) -> bool {
    !nvidia_gpu_present(root) || nvidia_explicitly_disabled(root) || nvidia_gpu_uses_nouveau(root)
}

fn nvidia_restart_required(root: &Path, _kernel: &str) -> bool {
    let installed = nvidia_userspace_versions(root);
    let version_file = root.join("sys/module/nvidia/version");

    if installed.is_empty() {
        return version_file.exists();
    }

    if version_file.exists() {
        return match fs::read_to_string(&version_file) {
            Ok(version) => {
                let version = version.trim();
                version.is_empty() || !installed.iter().any(|installed| installed == version)
            }
            // If the loaded module version cannot be read, be conservative.
            Err(_) => true,
        };
    }

    if nvidia_intentionally_inactive(root) {
        return false;
    }
    true
}

fn restart_recommended() -> Result<bool> {
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")?;
    let kernel = kernel.trim();
    if kernel.is_empty() {
        bail!("/proc/sys/kernel/osrelease is empty");
    }
    restart_recommended_in(Path::new("/"), kernel)
}

fn restart_recommended_in(root: &Path, kernel: &str) -> Result<bool> {
    if !valid_kver(kernel) {
        bail!("invalid kernel version '{kernel}'");
    }
    let vmlinuz = root.join("usr/lib/modules").join(kernel).join("vmlinuz");
    if !vmlinuz.is_file() {
        return Ok(true);
    }
    Ok(nvidia_restart_required(root, kernel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_available_counts_any_number_of_packages() {
        for count in 0..=4 {
            let stdout = (0..count)
                .map(|i| format!("package-{} 1.0-1 -> 1.1-1\n", i))
                .collect::<String>();
            assert_eq!(
                parse_checkupdates(Some(0), &stdout, "").unwrap(),
                count > 0,
                "package count {count}"
            );
        }
    }

    #[test]
    fn updates_available_uses_checkupdates_exit_status() {
        assert!(!parse_checkupdates(Some(2), "", "no updates").unwrap());
        assert!(parse_checkupdates(Some(1), "", "database locked").is_err());
        assert!(parse_checkupdates(None, "", "killed by signal").is_err());
    }

    fn temp_root() -> tempfile::TempDir {
        tempfile::tempdir().expect("create temp directory")
    }

    fn write_file(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn add_vmlinuz(root: &Path, kernel: &str) {
        write_file(
            &root.join("usr/lib/modules").join(kernel).join("vmlinuz"),
            "kernel",
        );
    }

    fn add_nvidia_gpu(root: &Path) {
        let device = root.join("sys/bus/pci/devices/0000:01:00.0");
        write_file(&device.join("vendor"), "0x10de\n");
        write_file(&device.join("class"), "0x030000\n");
    }

    fn add_nvidia_module(root: &Path, kernel: &str) {
        write_file(
            &root
                .join("usr/lib/modules")
                .join(kernel)
                .join("extramodules/nvidia.ko.zst"),
            "module",
        );
    }

    fn add_nvidia_userspace(root: &Path, version: &str) {
        write_file(
            &root
                .join("usr/lib")
                .join(format!("libnvidia-glcore.so.{version}")),
            "driver",
        );
    }

    fn add_loaded_nvidia_module(root: &Path, version: &str) {
        write_file(
            &root.join("sys/module/nvidia/version"),
            &format!("{version}\n"),
        );
    }

    #[cfg(unix)]
    fn add_nouveau_driver(root: &Path) {
        use std::os::unix::fs::symlink;
        let device = root.join("sys/bus/pci/devices/0000:01:00.0");
        let driver = root.join("sys/bus/pci/drivers/nouveau");
        fs::create_dir_all(&driver).unwrap();
        symlink(&driver, device.join("driver")).unwrap();
    }

    #[test]
    fn partial_update_failure_still_arms_trial_boot() {
        let mut armed = false;
        let outcome = finish_update(
            [
                ("Paru", Ok(())),
                ("Flatpak", Err(anyhow!("flatpak failed"))),
                ("Nix", Err(anyhow!("nix failed"))),
            ],
            || Ok(true),
            || {
                armed = true;
                BootTrialStatus::Armed
            },
        );

        assert!(outcome.restart_required);
        assert_eq!(outcome.failures.len(), 2);
        assert!(outcome
            .failures
            .iter()
            .any(|failure| failure == "Flatpak update failed: flatpak failed"));
        assert!(outcome
            .failures
            .iter()
            .any(|failure| failure == "Nix update failed: nix failed"));
        assert_eq!(outcome.boot_trial, BootTrialStatus::Armed);
        assert!(armed, "trial boot must be armed despite provider failures");
        assert!(!outcome.ok());
    }

    #[test]
    fn successful_update_without_restart_does_not_arm_trial_boot() {
        let mut armed = false;
        let outcome = finish_update(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            || Ok(false),
            || {
                armed = true;
                BootTrialStatus::Armed
            },
        );

        assert!(outcome.ok());
        assert!(!outcome.restart_required);
        assert_eq!(outcome.restart_detection_error, None);
        assert_eq!(outcome.boot_trial, BootTrialStatus::NotRequired);
        assert!(!armed);
    }

    #[test]
    fn restart_detection_error_with_successful_providers_is_not_ok() {
        let outcome = finish_update(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            || Err(anyhow!("cannot read kernel release")),
            || BootTrialStatus::Armed,
        );

        assert!(!outcome.ok());
        assert!(!outcome.restart_required);
        assert_eq!(
            outcome.restart_detection_error.as_deref(),
            Some("cannot read kernel release")
        );
        assert_eq!(outcome.boot_trial, BootTrialStatus::NotRequired);
    }

    #[test]
    fn restart_detection_error_keeps_provider_errors() {
        let mut armed = false;
        let outcome = finish_update(
            [
                ("Paru", Err(anyhow!("paru failed"))),
                ("Flatpak", Ok(())),
                ("Nix", Ok(())),
            ],
            || Err(anyhow!("cannot read kernel release")),
            || {
                armed = true;
                BootTrialStatus::Armed
            },
        );

        assert!(!outcome.ok());
        assert!(!outcome.restart_required);
        assert_eq!(
            outcome.restart_detection_error.as_deref(),
            Some("cannot read kernel release")
        );
        assert_eq!(
            outcome.failures,
            vec!["Paru update failed: paru failed".to_string()]
        );
        assert!(!armed);
    }

    #[test]
    fn failed_arming_does_not_fail_successful_update() {
        let outcome = finish_update(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            || Ok(true),
            || BootTrialStatus::Failed("pkexec denied".to_string()),
        );

        assert!(outcome.ok());
        assert!(outcome.restart_required);
        assert_eq!(
            outcome.boot_trial,
            BootTrialStatus::Failed("pkexec denied".to_string())
        );
    }

    #[test]
    fn skipped_arming_reports_reason() {
        let outcome = finish_update(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            || Ok(true),
            || BootTrialStatus::Skipped("system is not booted in UEFI mode".to_string()),
        );

        assert!(outcome.restart_required);
        assert_eq!(
            outcome.boot_trial,
            BootTrialStatus::Skipped("system is not booted in UEFI mode".to_string())
        );
    }

    #[test]
    fn arm_boot_trial_reports_missing_prerequisites() {
        let dir = temp_root();
        let efi = dir.path().join("efi");
        let helper = dir.path().join("pond-boot-bless");
        let grubenv = dir.path().join("grubenv");

        assert_eq!(
            arm_boot_trial_with(&efi, &helper, &grubenv, || Ok(())),
            BootTrialStatus::Skipped("system is not booted in UEFI mode".to_string())
        );

        fs::create_dir(&efi).unwrap();
        assert_eq!(
            arm_boot_trial_with(&efi, &helper, &grubenv, || Ok(())),
            BootTrialStatus::Skipped(format!("{} is not installed", helper.display()))
        );

        write_file(&helper, "#!/bin/sh\n");
        assert_eq!(
            arm_boot_trial_with(&efi, &helper, &grubenv, || Ok(())),
            BootTrialStatus::Skipped(format!(
                "boot environment block {} is missing",
                grubenv.display()
            ))
        );

        write_file(&grubenv, "env");
        assert_eq!(
            arm_boot_trial_with(&efi, &helper, &grubenv, || Err("pkexec failed".to_string())),
            BootTrialStatus::Failed("pkexec failed".to_string())
        );
        assert_eq!(
            arm_boot_trial_with(&efi, &helper, &grubenv, || Ok(())),
            BootTrialStatus::Armed
        );
    }

    #[test]
    fn restart_recommended_detects_missing_vmlinuz() {
        let dir = temp_root();
        assert!(restart_recommended_in(dir.path(), "7.3.8-pond1").unwrap());
    }

    #[test]
    fn restart_recommended_ignores_system_without_nvidia() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        assert!(!restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn restart_recommended_detects_nvidia_version_mismatch() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        add_loaded_nvidia_module(dir.path(), "565.1");
        assert!(restart_recommended_in(dir.path(), kernel).unwrap());

        add_loaded_nvidia_module(dir.path(), "570.124.04");
        assert!(!restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn restart_recommended_detects_installed_nvidia_without_loaded_module() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        add_nvidia_gpu(dir.path());
        add_nvidia_module(dir.path(), kernel);
        assert!(restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn restart_recommended_detects_missing_nvidia_module() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        add_nvidia_gpu(dir.path());
        assert!(restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn restart_recommended_ignores_intentionally_inactive_nvidia() {
        let kernel = "7.3.8-pond1";

        // No NVIDIA GPU present.
        let dir = temp_root();
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        add_nvidia_module(dir.path(), kernel);
        assert!(!restart_recommended_in(dir.path(), kernel).unwrap());

        // GPU and module present, but nvidia is explicitly blacklisted.
        let dir2 = temp_root();
        add_vmlinuz(dir2.path(), kernel);
        add_nvidia_userspace(dir2.path(), "570.124.04");
        add_nvidia_gpu(dir2.path());
        add_nvidia_module(dir2.path(), kernel);
        write_file(
            &dir2.path().join("etc/modprobe.d/blacklist.conf"),
            "blacklist nvidia\n",
        );
        assert!(!restart_recommended_in(dir2.path(), kernel).unwrap());

        // nvidia listed in a comma-separated kernel command-line blacklist.
        let dir3 = temp_root();
        add_vmlinuz(dir3.path(), kernel);
        add_nvidia_userspace(dir3.path(), "570.124.04");
        add_nvidia_gpu(dir3.path());
        add_nvidia_module(dir3.path(), kernel);
        write_file(
            &dir3.path().join("proc/cmdline"),
            "root=/dev/sda2 modprobe.blacklist=nouveau,nvidia quiet\n",
        );
        assert!(!restart_recommended_in(dir3.path(), kernel).unwrap());
    }

    #[test]
    #[cfg(unix)]
    fn restart_recommended_ignores_nouveau_bound_nvidia_gpu() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        add_nvidia_gpu(dir.path());
        add_nouveau_driver(dir.path());
        assert!(!restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn cmdline_blacklist_parses_comma_separated_modules() {
        assert!(cmdline_blacklists_nvidia(
            "root=/dev/sda2 modprobe.blacklist=nouveau,nvidia quiet"
        ));
        assert!(cmdline_blacklists_nvidia("module_blacklist=nvidia,nouveau"));
        assert!(cmdline_blacklists_nvidia(
            "rd.driver.blacklist=nouveau,nvidia"
        ));
        assert!(!cmdline_blacklists_nvidia("modprobe.blacklist=nouveau"));
        assert!(!cmdline_blacklists_nvidia("module_blacklist=nvidia_uvm"));
    }

    #[test]
    fn restart_recommended_rejects_invalid_kernel_version() {
        let dir = temp_root();
        assert!(restart_recommended_in(dir.path(), "../bad").is_err());
    }

    #[test]
    fn restart_recommended_detects_loaded_module_without_userspace() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_loaded_nvidia_module(dir.path(), "570.124.04");
        assert!(restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn restart_recommended_detects_unreadable_module_version() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        // A directory at the version path makes exists() true and read fail.
        fs::create_dir_all(dir.path().join("sys/module/nvidia/version")).unwrap();
        assert!(restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn critical_package_changes_trigger_restart_reliably() {
        let before = parse_pacman_q_critical(
            "linux-pond 7.3.8-1\nlinux-pond-headers 7.3.8-1\nfirefox 135.0-1\n",
        );
        let unchanged = parse_pacman_q_critical(
            "linux-pond 7.3.8-1\nlinux-pond-headers 7.3.8-1\nfirefox 136.0-1\n",
        );
        assert!(!critical_packages_changed(&before, &unchanged));

        let headers_only = parse_pacman_q_critical(
            "linux-pond 7.3.8-1\nlinux-pond-headers 7.3.9-1\nlinux-firmware 20261201-1\nlinux-firmware-amdgpu 20261201-1\nsystemd 260-1\nfirefox 136.0-1\n",
        );
        assert!(!critical_packages_changed(&before, &headers_only));

        let kernel_upgraded = parse_pacman_q_critical(
            "linux-pond 7.3.9-1\nlinux-pond-headers 7.3.9-1\nfirefox 136.0-1\n",
        );
        assert!(critical_packages_changed(&before, &kernel_upgraded));

        let nvidia_added =
            parse_pacman_q_critical("linux-pond 7.3.8-1\nnvidia-580xx-utils 580.196.11-1\n");
        assert!(critical_packages_changed(&before, &nvidia_added));

        let kernel_removed = parse_pacman_q_critical("firefox 136.0-1\n");
        assert!(critical_packages_changed(&before, &kernel_removed));
    }

    #[test]
    fn finish_update_with_tx_arms_boot_trial_even_when_runtime_heuristic_is_false() {
        let mut armed = false;
        let outcome = finish_update_with_tx(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            Ok(true),
            || Ok(false),
            || {
                armed = true;
                BootTrialStatus::Armed
            },
        );
        assert!(armed);
        assert!(outcome.restart_required);
        assert_eq!(outcome.restart_detection_error, None);
        assert_eq!(outcome.boot_trial, BootTrialStatus::Armed);
    }

    #[test]
    fn non_conf_modprobe_backups_do_not_disable_nvidia() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        add_nvidia_gpu(dir.path());
        fs::create_dir_all(dir.path().join("etc/modprobe.d")).unwrap();
        fs::write(
            dir.path().join("etc/modprobe.d/nvidia.conf.pacsave"),
            "blacklist nvidia\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("usr/lib/modprobe.d")).unwrap();
        fs::write(
            dir.path().join("usr/lib/modprobe.d/blacklist.conf.bak"),
            "blacklist nvidia\n",
        )
        .unwrap();
        assert!(restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn higher_precedence_modprobe_conf_overrides_lower_blacklist() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        add_nvidia_gpu(dir.path());
        fs::create_dir_all(dir.path().join("usr/lib/modprobe.d")).unwrap();
        fs::write(
            dir.path().join("usr/lib/modprobe.d/nvidia.conf"),
            "blacklist nvidia\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("etc/modprobe.d")).unwrap();
        fs::write(dir.path().join("etc/modprobe.d/nvidia.conf"), "").unwrap();
        assert!(restart_recommended_in(dir.path(), kernel).unwrap());
    }

    #[test]
    fn run_and_usr_local_modprobe_conf_disable_nvidia() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        add_nvidia_userspace(dir.path(), "570.124.04");
        add_nvidia_gpu(dir.path());
        fs::create_dir_all(dir.path().join("run/modprobe.d")).unwrap();
        fs::write(
            dir.path().join("run/modprobe.d/blacklist.conf"),
            "blacklist nvidia\n",
        )
        .unwrap();
        assert!(!restart_recommended_in(dir.path(), kernel).unwrap());

        let dir2 = temp_root();
        add_vmlinuz(dir2.path(), kernel);
        add_nvidia_userspace(dir2.path(), "570.124.04");
        add_nvidia_gpu(dir2.path());
        fs::create_dir_all(dir2.path().join("usr/local/lib/modprobe.d")).unwrap();
        fs::write(
            dir2.path().join("usr/local/lib/modprobe.d/blacklist.conf"),
            "blacklist nvidia\n",
        )
        .unwrap();
        assert!(!restart_recommended_in(dir2.path(), kernel).unwrap());
    }

    #[test]
    fn tx_snapshot_before_failure_reports_restart_detection_error() {
        let before = Err(anyhow!("pacman missing"));
        let after = Ok(parse_pacman_q_critical("linux-pond 7.3.8-1\n"));
        let tx = resolve_tx_restart(before, after);
        let outcome = finish_update_with_tx(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            tx,
            || Ok(false),
            || BootTrialStatus::Armed,
        );
        assert!(!outcome.restart_required);
        assert!(outcome
            .restart_detection_error
            .as_deref()
            .is_some_and(|e| e.contains("before-update package snapshot")));
        assert!(!outcome.ok());
    }

    #[test]
    fn tx_snapshot_after_failure_reports_restart_detection_error() {
        let before = Ok(parse_pacman_q_critical("linux-pond 7.3.8-1\n"));
        let after = Err(anyhow!("pacman exited 1"));
        let tx = resolve_tx_restart(before, after);
        let outcome = finish_update_with_tx(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            tx,
            || Ok(false),
            || BootTrialStatus::Armed,
        );
        assert!(!outcome.restart_required);
        assert!(outcome
            .restart_detection_error
            .as_deref()
            .is_some_and(|e| e.contains("after-update package snapshot")));
        assert!(!outcome.ok());
    }

    #[test]
    fn tx_snapshot_both_failures_report_restart_detection_error() {
        let tx = resolve_tx_restart(Err(anyhow!("before err")), Err(anyhow!("after err")));
        let outcome = finish_update_with_tx(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            tx,
            || Ok(false),
            || BootTrialStatus::Armed,
        );
        assert!(!outcome.restart_required);
        assert!(outcome.restart_detection_error.is_some());
        assert!(!outcome.ok());
    }

    #[test]
    fn tx_snapshot_unchanged_uses_runtime_restart_detection() {
        let snap = parse_pacman_q_critical("linux-pond 7.3.8-1\n");
        let tx = resolve_tx_restart(Ok(snap.clone()), Ok(snap));
        let outcome = finish_update_with_tx(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            tx,
            || Ok(false),
            || BootTrialStatus::Armed,
        );
        assert!(!outcome.restart_required);
        assert_eq!(outcome.restart_detection_error, None);
        assert_eq!(outcome.boot_trial, BootTrialStatus::NotRequired);
        assert!(outcome.ok());
    }

    #[test]
    fn tx_snapshot_critical_change_triggers_restart_and_arms_trial() {
        let before = parse_pacman_q_critical("grub 2.12-1\n");
        let after = parse_pacman_q_critical("grub 2.12-2\n");
        let tx = resolve_tx_restart(Ok(before), Ok(after));
        let mut armed = false;
        let outcome = finish_update_with_tx(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            tx,
            || Ok(false),
            || {
                armed = true;
                BootTrialStatus::Armed
            },
        );
        assert!(armed);
        assert!(outcome.restart_required);
        assert_eq!(outcome.restart_detection_error, None);
        assert_eq!(outcome.boot_trial, BootTrialStatus::Armed);
    }

    #[test]
    fn restart_recommended_detects_libglx_nvidia_when_glcore_missing() {
        let dir = temp_root();
        let kernel = "7.3.8-pond1";
        add_vmlinuz(dir.path(), kernel);
        fs::create_dir_all(dir.path().join("usr/lib")).unwrap();
        fs::write(dir.path().join("usr/lib/libGLX_nvidia.so.570.124.04"), "").unwrap();
        fs::write(dir.path().join("usr/lib/libGLX_nvidia.so.1"), "").unwrap();
        add_nvidia_gpu(dir.path());
        add_loaded_nvidia_module(dir.path(), "570.86.16");
        assert!(restart_recommended_in(dir.path(), kernel).unwrap());
    }
}
