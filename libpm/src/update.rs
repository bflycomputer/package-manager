use std::{fs, path::Path, process::Command, thread};

use anyhow::{anyhow, bail, Context, Result};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub restart_required: bool,
    pub failures: Vec<String>,
}

impl UpdateOutcome {
    pub fn ok(&self) -> bool {
        self.failures.is_empty()
    }
}

pub fn updates_available() -> Result<bool> {
    let output = Command::new("checkupdates")
        .output()
        .context("running checkupdates")?;
    match output.status.code() {
        Some(0) => Ok(String::from_utf8_lossy(&output.stdout).lines().count() > 3),
        Some(2) => Ok(false),
        _ => bail!(
            "checkupdates failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

pub fn update() -> UpdateOutcome {
    let (paru, flatpak, nix) = thread::scope(|scope| {
        let paru = scope.spawn(|| crate::paru::update().and_then(|()| crate::nix::update_gpu()));
        let flatpak = crate::flatpak::update();
        let nix = crate::nix::update();
        let paru = paru
            .join()
            .unwrap_or_else(|_| Err(anyhow!("Paru update worker panicked")));
        (paru, flatpak, nix)
    });

    finish_update(
        [("Paru", paru), ("Flatpak", flatpak), ("Nix", nix)],
        restart_recommended,
        arm_boot_trial,
    )
}

/// Combine provider results with restart detection. A failed provider must
/// never suppress restart detection or trial-boot arming for updates that
/// already succeeded.
fn finish_update(
    results: impl IntoIterator<Item = (&'static str, Result<()>)>,
    detect_restart: impl FnOnce() -> Result<bool>,
    arm_trial: impl FnOnce(),
) -> UpdateOutcome {
    let failures: Vec<String> = results
        .into_iter()
        .filter_map(|(source, result)| Some(format!("{source} update failed: {:#}", result.err()?)))
        .collect();
    let restart_required = match detect_restart() {
        Ok(restart) => restart,
        Err(error) => {
            eprintln!("warning: could not determine whether a restart is required: {error:#}");
            false
        }
    };
    if restart_required {
        arm_trial();
    }
    UpdateOutcome {
        restart_required,
        failures,
    }
}

/// Arm the next boot as a trial run after a restart is recommended.
/// Never fail the update if arming is unavailable or fails.
fn arm_boot_trial() {
    const POND_BOOT_BLESS: &str = "/usr/bin/pond-boot-bless";
    const POND_GRUBENV: &str = "/boot/efi/EFI/pond/grubenv";

    // BIOS systems have no EFI grubenv to arm.
    if !Path::new("/sys/firmware/efi").exists()
        || !Path::new(POND_BOOT_BLESS).is_file()
        || !Path::new(POND_GRUBENV).is_file()
    {
        return;
    }

    match Command::new("pkexec")
        .args(["pm-root", "pond-boot-bless", "arm-auto"])
        .output()
    {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            eprintln!(
                "warning: could not arm next boot trial via pond-boot-bless: {}",
                if stderr.trim().is_empty() {
                    output.status.to_string()
                } else {
                    stderr.trim().to_string()
                }
            );
        }
        Err(err) => {
            eprintln!("warning: could not run pkexec pm-root pond-boot-bless arm-auto: {err}");
        }
    }
}

fn restart_recommended() -> Result<bool> {
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease")?;
    if !Path::new("/usr/lib/modules")
        .join(kernel.trim())
        .join("vmlinuz")
        .exists()
    {
        return Ok(true);
    }
    if let Ok(nvidia) = fs::read_to_string("/sys/module/nvidia/version") {
        if !Path::new(&format!("/usr/lib/libnvidia-glcore.so.{}", nvidia.trim())).exists() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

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
            || armed = true,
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
        assert!(armed, "trial boot must be armed despite provider failures");
    }

    #[test]
    fn successful_update_without_restart_does_not_arm_trial_boot() {
        let mut armed = false;
        let outcome = finish_update(
            [("Paru", Ok(())), ("Flatpak", Ok(())), ("Nix", Ok(()))],
            || Ok(false),
            || armed = true,
        );

        assert!(outcome.ok());
        assert!(!outcome.restart_required);
        assert!(!armed);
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
            || armed = true,
        );

        assert!(!outcome.restart_required);
        assert!(!armed);
        assert_eq!(
            outcome.failures,
            vec!["Paru update failed: paru failed".to_string()]
        );
    }
}
