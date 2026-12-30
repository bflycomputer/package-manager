//! Which remotes, definitions and installed commits are trusted.
use super::{file::fingerprints, installations::root};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{bail, Context, Result};
use libflatpak::{gio, glib, prelude::*, Installation, InstalledRef};

const NC: Option<&gio::Cancellable> = None;

pub(crate) const FLATHUB_URL: &str = "https://dl.flathub.org/repo/";

const FLATHUB_FINGERPRINT: &str = "6E5C05D979C76DAF93C081354184DD4D907A7CAE";

/// A repository is identified by its URL and the fingerprint of its one primary key.
#[derive(Clone)]
pub(crate) struct Source {
    pub url: String,
    pub fingerprint: String,
}

pub(crate) fn flathub() -> Source {
    #[cfg(feature = "flatpakref-test-seam")]
    let fingerprint = std::env::var("POND_PM_TEST_FLATHUB_FPR")
        .unwrap_or_else(|_| FLATHUB_FINGERPRINT.to_owned());
    #[cfg(not(feature = "flatpakref-test-seam"))]
    let fingerprint = FLATHUB_FINGERPRINT.to_owned();
    Source {
        url: FLATHUB_URL.to_owned(),
        fingerprint,
    }
}

/// Enabled, commit and summary verification on, and URL plus exact key of a trusted source.
pub(crate) fn trusted_remote(inst: &Installation, name: &str, trust: &[Source]) -> Result<()> {
    inst.drop_caches(NC).ok();
    let Ok(remote) = inst.remote_by_name(name, NC) else {
        bail!("remote {name} does not exist");
    };
    if remote.is_disabled() {
        bail!("remote {name} is disabled");
    }
    let config = glib::KeyFile::new();
    config.load_from_file(root(inst)?.join("repo/config"), glib::KeyFileFlags::NONE)?;
    let summary = config
        .boolean(&format!("remote \"{name}\""), "gpg-verify-summary")
        .unwrap_or(false);
    if !remote.is_gpg_verify() || !summary {
        bail!("remote {name} has signature verification off");
    }
    if !trust.iter().any(|s| is_source(inst, name, s)) {
        bail!("remote {name} URL and key do not match a trusted source");
    }
    Ok(())
}

/// Whether the remote has exactly this URL and this one primary key.
fn is_source(inst: &Installation, name: &str, source: &Source) -> bool {
    let url_matches = inst
        .remote_by_name(name, NC)
        .is_ok_and(|r| r.url().is_some_and(|u| u == source.url.as_str()));
    url_matches
        && root(inst)
            .and_then(|r| fingerprints(&r.join(format!("repo/{name}.trustedkeys.gpg"))))
            .is_ok_and(|keys| keys == [source.fingerprint.clone()])
}

/// Looser, for removing our own remote: the URL matches and the source's key is among its keys, to
/// which repository metadata may have added. Also true if adding it was cut short before the key.
pub(crate) fn may_be_source(inst: &Installation, name: &str, source: &Source) -> bool {
    let keyless = root(inst).is_ok_and(|r| {
        matches!(
            r.join(format!("repo/{name}.trustedkeys.gpg")).try_exists(),
            Ok(false)
        )
    });
    let url_matches = inst
        .remote_by_name(name, NC)
        .is_ok_and(|r| r.url().is_some_and(|u| u == source.url.as_str()));
    let has_key = || {
        root(inst)
            .and_then(|r| fingerprints(&r.join(format!("repo/{name}.trustedkeys.gpg"))))
            .is_ok_and(|keys| keys.contains(&source.fingerprint))
    };
    url_matches && (keyless || has_key())
}

/// The key in the distribution's `flathub.flatpakrepo`, for a system installation that has
/// no Flathub remote yet: Flatpak creates it only when something privileged opens the repository.
pub(crate) fn shipped_flathub_key(system: &Installation, flathub: &Source) -> Result<Vec<u8>> {
    let config = glib::KeyFile::new();
    match config.load_from_file(root(system)?.join("repo/config"), glib::KeyFileFlags::NONE) {
        Ok(()) => {
            // Flatpak records each definition it applied, so this one was removed on purpose.
            if config
                .string("core", "xa.applied-remotes")
                .is_ok_and(|names| names.split(';').any(|n| n == "flathub"))
            {
                bail!("the system flathub remote was removed");
            }
        }
        Err(e) if e.matches(glib::FileError::Noent) => {}
        Err(e) => return Err(e).context("reading the system repository"),
    }
    let directory = |variable: &str, default: &str| {
        std::env::var_os(variable)
            .map_or_else(|| PathBuf::from(default), PathBuf::from)
            .join("remotes.d/flathub.flatpakrepo")
    };
    // The same precedence as Flatpak: the data directory wins over the configuration directory.
    let file = [
        directory("FLATPAK_DATA_DIR", "/usr/share/flatpak"),
        directory("FLATPAK_CONFIG_DIR", "/etc/flatpak"),
    ]
    .into_iter()
    .find(|f| f.exists())
    .context("the system has no flathub remote and no definition of one")?;
    let definition = glib::KeyFile::new();
    definition
        .load_from_file(&file, glib::KeyFileFlags::NONE)
        .with_context(|| format!("cannot read {}", file.display()))?;
    let url = definition.string("Flatpak Repo", "Url")?;
    let key = glib::base64_decode(&definition.string("Flatpak Repo", "GPGKey")?);
    let scratch = tempfile::NamedTempFile::new().context("creating a temporary file")?;
    fs::write(scratch.path(), &key).context("writing the key")?;
    if url != flathub.url.as_str() || fingerprints(scratch.path())? != [flathub.fingerprint.clone()]
    {
        bail!("{} is not the pinned Flathub", file.display());
    }
    Ok(key)
}

pub(crate) fn commit_variant(data: Vec<u8>) -> glib::Variant {
    let ty = glib::VariantTy::new("(a{sv}aya(say)sstayay)").expect("valid type");
    glib::Variant::from_data_with_type(data, ty)
}

/// Offline check of a commit: bound to `full_ref` and signed by a key in `keyring`.
pub(crate) fn signed_commit(object: &Path, keyring: &Path, full_ref: &str) -> Result<()> {
    let data = fs::read(object.with_extension("commit")).context("commit object is missing")?;
    let commit = commit_variant(data);
    let bound = glib::VariantDict::new(Some(&commit.child_value(0)))
        .lookup::<Vec<String>>("ostree.ref-binding")
        .ok()
        .flatten()
        .is_some_and(|refs| refs.iter().any(|r| r == full_ref));
    if !bound {
        bail!("installed commit is not bound to this ref");
    }
    let meta = fs::read(object.with_extension("commitmeta"))
        .context("installed commit has no signature")?;
    let ty = glib::VariantTy::new("a{sv}").expect("valid type");
    let meta = glib::Variant::from_data_with_type(meta, ty);
    let signatures = glib::VariantDict::new(Some(&meta))
        .lookup::<Vec<Vec<u8>>>("ostree.gpgsigs")
        .ok()
        .flatten()
        .unwrap_or_default();
    let scratch = tempfile::tempdir().context("creating a temporary directory")?;
    let file = scratch.path().join("signature");
    for signature in signatures {
        fs::write(&file, signature)?;
        let out = Command::new("gpgv")
            .arg("--keyring")
            .arg(keyring)
            .arg(&file)
            .arg(object.with_extension("commit"))
            .output()
            .context("starting gpgv")?;
        if out.status.success() {
            return Ok(());
        }
    }
    bail!("installed commit is not signed by the key of its origin")
}

/// Provenance of bytes already on disk: trusted origin and a commit that origin signed.
pub(crate) fn trusted_installed(
    inst: &Installation,
    r: &InstalledRef,
    trust: &[Source],
) -> Result<()> {
    let origin = r.origin().context("no origin recorded")?;
    trusted_remote(inst, &origin, trust)?;
    let commit = r.commit().context("no commit recorded")?;
    let full = r.format_ref().context("unformattable ref")?;
    let (directory, file) = commit.split_at_checked(2).context("invalid commit ID")?;
    signed_commit(
        &root(inst)?.join(format!("repo/objects/{directory}/{file}")),
        &root(inst)?.join(format!("repo/{origin}.trustedkeys.gpg")),
        &full,
    )
}

pub(crate) fn keyfile(bytes: &[u8]) -> Result<glib::KeyFile> {
    let file = glib::KeyFile::new();
    file.load_from_bytes(&glib::Bytes::from(bytes), glib::KeyFileFlags::NONE)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flathub_is_pinned_without_the_test_seam() {
        if cfg!(not(feature = "flatpakref-test-seam")) {
            std::env::set_var("POND_PM_TEST_FLATHUB_FPR", "0000");
            assert_eq!(
                flathub().fingerprint,
                "6E5C05D979C76DAF93C081354184DD4D907A7CAE"
            );
        }
    }

    /// Run by tests/flatpakref against real signed Flathub commits (needs gpgv).
    #[test]
    #[ignore]
    fn accepts_real_signed_flathub_commits() {
        let dir = PathBuf::from(std::env::var("POND_PM_COMMITS_DIR").expect("POND_PM_COMMITS_DIR"));
        let list = fs::read_to_string(dir.join("commits.txt")).unwrap();
        for (full, digest) in list.lines().filter_map(|l| l.split_once(' ')) {
            signed_commit(&dir.join(digest), &dir.join("flathub.gpg"), full).unwrap();
            println!("ACCEPTED {full}");
        }
    }

    fn variable(name: &str) -> String {
        std::env::var("POND_PM_SANDBOX").expect("run only by tests/flatpakref, inside its sandbox");
        std::env::var(name).expect(name)
    }

    /// Run by tests/flatpakref: judges the named per-user remotes against one source.
    #[test]
    #[ignore]
    fn judges_remotes_from_environment() {
        let source = Source {
            url: variable("POND_PM_SOURCE_URL"),
            fingerprint: variable("POND_PM_SOURCE_FPR"),
        };
        let user = Installation::new_user(NC).unwrap();
        for name in variable("POND_PM_REMOTES").split(' ') {
            let trusted = trusted_remote(&user, name, std::slice::from_ref(&source)).is_ok();
            let ours = may_be_source(&user, name, &source);
            println!("\nREMOTE {name} {trusted} {ours}");
        }
    }

    #[test]
    #[ignore]
    fn reads_the_shipped_flathub_key_from_environment() {
        variable("POND_PM_SANDBOX");
        let system = Installation::new_system(NC).unwrap();
        match shipped_flathub_key(&system, &flathub()) {
            Ok(_) => println!("\nSHIPPED accepted"),
            Err(e) => println!("\nSHIPPED refused: {e:#}"),
        }
    }
}
