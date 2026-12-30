//! Every Flatpak installation on the machine. One that cannot be read is an error.
use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{bail, Context, Result};
use libflatpak::{gio, glib, prelude::*, Installation};

const NC: Option<&gio::Cancellable> = None;

pub(crate) fn root(inst: &Installation) -> Result<PathBuf> {
    inst.path()
        .and_then(|f| f.path())
        .context("an installation has no path")
}

/// User, default system and every extra system installation.
pub(super) fn installations() -> Result<Vec<Installation>> {
    let mut all = Vec::new();
    // Opening a user installation creates it, and `inspect` must not change anything.
    let user = std::env::var_os("FLATPAK_USER_DIR")
        .map_or_else(|| glib::user_data_dir().join("flatpak"), PathBuf::from);
    if user
        .try_exists()
        .context("looking for the user installation")?
    {
        all.push(Installation::new_user(NC)?);
    }
    all.extend(libflatpak::system_installations(NC).context("listing system installations")?);
    // libflatpak silently drops an installation it cannot open, so compare with its configuration.
    for (file, path) in configured()? {
        if !all.iter().any(|i| root(i).is_ok_and(|r| r == path)) {
            bail!(
                "the installation at {} configured in {} cannot be opened",
                path.display(),
                file.display()
            );
        }
    }
    Ok(all)
}

/// Extra system installations as declared in installations.d. Unreadable entries are errors.
fn configured() -> Result<Vec<(PathBuf, PathBuf)>> {
    // The same variable libflatpak reads to find its configuration.
    let dir = std::env::var_os("FLATPAK_CONFIG_DIR")
        .map_or_else(|| PathBuf::from("/etc/flatpak"), PathBuf::from);
    let mut out = Vec::new();
    for file in children(&dir.join("installations.d"))? {
        if !file.extension().is_some_and(|e| e == "conf") {
            continue;
        }
        let config = glib::KeyFile::new();
        config
            .load_from_file(&file, glib::KeyFileFlags::NONE)
            .with_context(|| format!("cannot read {}", file.display()))?;
        for group in config
            .groups()
            .iter()
            .filter(|g| g.as_str().starts_with("Installation "))
        {
            let path = config
                .string(group.as_str(), "Path")
                .with_context(|| format!("no Path in {}", file.display()))?;
            out.push((file.clone(), PathBuf::from(path.as_str())));
        }
    }
    Ok(out)
}

pub(super) fn children(dir: &Path) -> Result<Vec<PathBuf>> {
    let context = || format!("cannot read {}", dir.display());
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|e| Ok(e.with_context(context)?.path()))
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(context),
    }
}

/// name/arch/branch directories below `dir`.
pub(super) fn triples(dir: &Path) -> Result<Vec<(String, String, String, PathBuf)>> {
    let file = |p: &Path| {
        p.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let mut out = Vec::new();
    for name in children(dir)?.into_iter().filter(|p| p.is_dir()) {
        for arch in children(&name)?.into_iter().filter(|p| p.is_dir()) {
            for branch in children(&arch)?.into_iter().filter(|p| p.is_dir()) {
                out.push((file(&name), file(&arch), file(&branch), branch));
            }
        }
    }
    Ok(out)
}

pub(super) fn label(inst: &Installation) -> String {
    if inst.is_user() {
        "user".into()
    } else {
        inst.id()
            .map_or_else(|| "system".into(), |id| format!("system:{id}"))
    }
}
