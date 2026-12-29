mod delta;
mod download;
mod kernel;
pub(crate) mod sync;

use std::{fs, path::Path, process::Command, thread};

use anyhow::{anyhow, bail, Context, Result};

use crate::managers::{nix, paru};

pub fn updates_available() -> Result<&'static str> {
    let output = Command::new("checkupdates")
        .output()
        .context("running checkupdates")?;
    match output.status.code() {
        Some(0) => {
            let updates = String::from_utf8_lossy(&output.stdout);
            Ok(if updates.lines().count() <= 3 {
                "none"
            } else if major_shell_update(&updates) {
                "major"
            } else {
                "available"
            })
        }
        Some(2) => Ok("none"),
        _ => bail!(
            "checkupdates failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

fn major_shell_update(updates: &str) -> bool {
    updates
        .lines()
        .filter_map(|line| line.strip_prefix("pond-shell ")?.split_once(" -> "))
        .any(|(old, new)| old.split('.').take(2).ne(new.split('.').take(2)))
}

pub fn update() -> Result<bool> {
    let (paru, nix) = thread::scope(|scope| {
        let paru = scope.spawn(|| paru::update().and_then(|()| nix::update_gpu()));
        let nix = nix::update();
        let paru = paru
            .join()
            .unwrap_or_else(|_| Err(anyhow!("Paru update worker panicked")));
        (paru, nix)
    });

    let failures: Vec<String> = [("Paru", paru), ("Nix", nix)]
        .into_iter()
        .filter_map(|(source, result)| Some(format!("{source} update failed: {:#}", result.err()?)))
        .collect();
    if !failures.is_empty() {
        bail!("{}", failures.join("\n"));
    }
    Ok(restart_recommended().unwrap_or(false))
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
