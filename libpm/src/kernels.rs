use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use anyhow::{ensure, Context, Result};

use crate::download::{run, CACHE, PACKAGES};

// Must be on the same subvolume as /usr and /boot, so pm -u can move the files instantly.
const PREPARED: &str = "/var/lib/pond-pm/kernels";

pub(crate) fn prepare_kernels(files: &[&str]) -> Result<()> {
    let list = files.join("\n");
    let ready = format!("{PREPARED}/ready");
    if fs::read_to_string(&ready).is_ok_and(|prepared| prepared == list) {
        return Ok(());
    }
    if Path::new(PREPARED).exists() {
        fs::remove_dir_all(PREPARED).context("removing the old prepared kernels")?;
    }
    if files.is_empty() {
        return Ok(());
    }
    let prepared = prepare(files).and_then(|()| Ok(fs::write(ready, list)?));
    if prepared.is_err() {
        let _ = fs::remove_dir_all(PREPARED);
    }
    prepared
}

fn prepare(files: &[&str]) -> Result<()> {
    let before = packages_changed()?;
    let [modules, boot] = ["usr/lib/modules", "boot"].map(|path| format!("{PREPARED}/{path}"));
    fs::create_dir_all(&modules)?;
    fs::create_dir(&boot)?;
    symlink("usr/lib", format!("{PREPARED}/lib"))?;
    for file in files {
        let package = find(file)?;
        let mut signature = package.clone().into_os_string();
        signature.push(".sig");
        run(Command::new("pacman-key").arg("--verify").arg(signature).arg(&package))?;
        run(Command::new("bsdtar")
            .args(["-C", PREPARED, "-xpf"])
            .arg(&package)
            .arg("usr/lib/modules"))?;
    }
    for kernel in fs::read_dir(&modules)? {
        let kernel = kernel?;
        let version = kernel.file_name();
        let name = fs::read_to_string(kernel.path().join("pkgbase"))?;
        let name = name.trim();
        run(Command::new("depmod").args(["-b", PREPARED]).arg(&version))?;
        run(Command::new("mkinitcpio")
            .args(["-r", PREPARED, "-g", &format!("{boot}/initramfs-{name}.img"), "-k"])
            .arg(&version))?;
        fs::copy(kernel.path().join("vmlinuz"), format!("{boot}/vmlinuz-{name}"))?;
    }
    ensure!(packages_changed()? == before, "packages changed at the same time");
    run(Command::new("sync").args(["-f", PREPARED]))?;
    Ok(())
}

fn find(file: &str) -> Result<PathBuf> {
    [
        format!("{PACKAGES}/{}", file.trim_end_matches(".zst")),
        format!("{PACKAGES}/{file}"),
        format!("{CACHE}/{file}"),
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|path| path.exists())
    .with_context(|| format!("{file} is missing"))
}

fn packages_changed() -> Result<SystemTime> {
    ensure!(!Path::new("/var/lib/pacman/db.lck").exists(), "another update is running");
    Ok(fs::metadata("/var/lib/pacman/local")?.modified()?)
}
