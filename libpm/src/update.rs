use std::{fs, path::Path, process::Command, thread};

use anyhow::{anyhow, bail, Context, Result};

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

pub fn update() -> Result<bool> {
    let (paru, flatpak, nix) = thread::scope(|scope| {
        let paru = scope.spawn(|| crate::paru::update().and_then(|()| crate::nix::update_gpu()));
        let flatpak = crate::flatpak::update();
        let nix = crate::nix::update();
        let paru = paru
            .join()
            .unwrap_or_else(|_| Err(anyhow!("Paru update worker panicked")));
        (paru, flatpak, nix)
    });

    let failures: Vec<String> = [("Paru", paru), ("Flatpak", flatpak), ("Nix", nix)]
        .into_iter()
        .filter_map(|(source, result)| Some(format!("{source} update failed: {:#}", result.err()?)))
        .collect();
    if !failures.is_empty() {
        bail!("{}", failures.join("\n"));
    }
    let restart = restart_recommended().unwrap_or(false);
    if restart {
        arm_boot_trial();
    }
    Ok(restart)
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
