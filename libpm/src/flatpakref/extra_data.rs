//! What an operation will download besides its commit: the "extra data" files. libflatpak takes
//! their URL, size and checksum from `xa.extra-data-sources` in the commit object, so the plan
//! reads them from that same commit, after checking its hash, ref and signature.
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{bail, Context, Result};
use libflatpak::{gio, gio::prelude::CancellableExt, glib};
use serde::Serialize;

use super::trust;

const GROUP: &str = "Extra Data";
const SOURCES: &str = "xa.extra-data-sources";
const FIELDS: [&str; 4] = ["name", "checksum", "size", "uri"];

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(crate) struct Source {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub installed_size: u64,
    pub sha256: String,
}

/// The sources `[Extra Data]` declares, sorted. Keys are numbered `name`, `name1`, `name2` and
/// so on; real Flathub metadata (openh264) also has one `_1` set. Every set must be complete.
pub(crate) fn declared(meta: &glib::KeyFile) -> Result<Vec<Source>> {
    if !meta.has_group(GROUP) {
        return Ok(Vec::new());
    }
    let mut suffixes = std::collections::BTreeSet::new();
    for key in meta.keys(GROUP)?.iter() {
        let key = key.as_str();
        if matches!(key, "installed-size" | "NoRuntime") {
            continue;
        }
        let suffix = FIELDS
            .iter()
            .find_map(|field| key.strip_prefix(field))
            .filter(|s| *s == "_1" || s.chars().all(|c| c.is_ascii_digit()))
            .with_context(|| format!("unknown key {key} in [{GROUP}]"))?;
        suffixes.insert(suffix.to_owned());
    }
    let mut sources = Vec::new();
    for suffix in suffixes {
        let value = |field: &str| {
            meta.string(GROUP, &format!("{field}{suffix}"))
                .map(|v| v.to_string())
                .with_context(|| format!("incomplete [{GROUP}]: no {field}{suffix}"))
        };
        let installed_size = if suffix.is_empty() && meta.has_key(GROUP, "installed-size")? {
            meta.uint64(GROUP, "installed-size")?
        } else {
            0
        };
        sources.push(Source {
            name: value("name")?,
            url: value("uri")?,
            size: value("size")?
                .parse()
                .with_context(|| format!("size{suffix} is not a number"))?,
            installed_size,
            sha256: value("checksum")?,
        });
    }
    sources.sort();
    Ok(sources)
}

/// The list in a commit object, sorted, with the same checks Flatpak applies before using it.
fn listed(commit: &glib::Variant) -> Result<Vec<Source>> {
    let mut lists = commit
        .child_value(0)
        .iter()
        .filter(|entry| entry.child_value(0).str() == Some(SOURCES))
        .filter_map(|entry| entry.child_value(1).as_variant());
    let Some(list) = lists.next() else {
        return Ok(Vec::new());
    };
    if lists.next().is_some() || list.type_().as_str() != "a(ayttays)" {
        bail!("the commit's {SOURCES} cannot be parsed");
    }
    let mut sources = Vec::new();
    for entry in list.iter() {
        let (mut name, size, installed_size, sha256, url): (Vec<u8>, u64, u64, Vec<u8>, String) =
            entry
                .get()
                .context("an extra-data source cannot be parsed")?;
        if name.pop() != Some(0) {
            bail!("an extra-data name is not terminated");
        }
        let name = String::from_utf8(name).context("an extra-data name is not UTF-8")?;
        if matches!(name.as_str(), "" | "." | "..") || name.contains(['/', '\0']) {
            bail!("invalid extra-data name {name:?}");
        }
        if !url.starts_with("https:") && !url.starts_with("http:") {
            bail!("unsupported extra-data URL {url}");
        }
        // Stored big-endian.
        let (size, installed_size) = (u64::from_be(size), u64::from_be(installed_size));
        if size == 0 || sha256.len() != 32 {
            bail!("invalid size or checksum for extra data {name}");
        }
        sources.push(Source {
            name,
            url,
            size,
            installed_size,
            sha256: sha256.iter().map(|b| format!("{b:02x}")).collect(),
        });
    }
    sources.sort();
    Ok(sources)
}

/// Runs `ostree`, stopping it if the install is cancelled.
fn ostree(repo: &Path, args: &[&str], cancel: &gio::Cancellable) -> Result<()> {
    let mut child = Command::new("ostree")
        .arg(format!("--repo={}", repo.display()))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .context("starting ostree")?;
    loop {
        if let Some(status) = child.try_wait().context("waiting for ostree")? {
            if !status.success() {
                bail!("ostree {} failed ({status})", args[0]);
            }
            return Ok(());
        }
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            bail!("cancelled");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A scratch repository that receives commit objects only, never content.
pub(crate) struct Commits(tempfile::TempDir);

impl Commits {
    pub(crate) fn new(cancel: &gio::Cancellable) -> Result<Self> {
        let dir = tempfile::tempdir().context("creating a temporary directory")?;
        ostree(dir.path(), &["init", "--mode=bare-user-only"], cancel)?;
        Ok(Self(dir))
    }

    /// Fetches `commit` from `url` and returns the extra-data sources it lists. Fails unless the
    /// object has that hash, is bound to `full_ref` and is signed by a key in `keyring`.
    /// `metadata` is what the plan was built from; it and the commit's own must declare the same.
    pub(crate) fn sources(
        &self,
        (url, keyring): (&str, &Path),
        full_ref: &str,
        commit: &str,
        metadata: &glib::KeyFile,
        cancel: &gio::Cancellable,
    ) -> Result<Vec<Source>> {
        let (directory, file) = commit.split_at_checked(2).context("invalid commit ID")?;
        if commit.len() != 64 || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("invalid commit ID");
        }
        let repo = self.0.path();
        let remote = glib::compute_checksum_for_string(
            glib::ChecksumType::Sha256,
            format!("{url} {}", keyring.display()),
        )
        .context("computing SHA-256")?;
        let import = format!("--gpg-import={}", keyring.display());
        ostree(
            repo,
            &["remote", "add", "--if-not-exists", &import, &remote, url],
            cancel,
        )?;
        // Flathub answers 403 to a request for a commit object that does not name its ref.
        let header = format!("--http-header=Flatpak-Ref={full_ref}");
        ostree(
            repo,
            &["pull", "--commit-metadata-only", &header, &remote, commit],
            cancel,
        )?;
        let object = repo.join(format!("objects/{directory}/{file}"));
        let data = fs::read(object.with_extension("commit")).context("commit object is missing")?;
        let hash = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &data)
            .context("computing SHA-256")?;
        if hash != commit {
            bail!("the commit object does not have the planned hash");
        }
        trust::signed_commit(&object, keyring, full_ref)?;
        let commit = trust::commit_variant(data);
        let signed = listed(&commit)?;
        let own = glib::VariantDict::new(Some(&commit.child_value(0)))
            .lookup::<String>("xa.metadata")
            .ok()
            .flatten()
            .context("the commit has no metadata")?;
        let own = trust::keyfile(own.as_bytes())?;
        if declared(metadata)? != signed || declared(&own)? != signed {
            bail!("[{GROUP}] and the signed list of extra-data sources differ");
        }
        Ok(signed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(keys: &str) -> Result<Vec<Source>> {
        declared(&trust::keyfile(format!("[Extra Data]\n{keys}").as_bytes()).unwrap())
    }

    fn set(suffix: &str) -> String {
        format!(
            "name{suffix}=f{suffix}\nchecksum{suffix}=c\nsize{suffix}=1\nuri{suffix}=https://h/f\n"
        )
    }

    /// Run by tests/flatpakref against the real signed openh264 commit (needs gpgv).
    #[test]
    #[ignore]
    fn reads_the_real_openh264_sources() {
        let dir = std::path::PathBuf::from(
            std::env::var("POND_PM_COMMITS_DIR").expect("POND_PM_COMMITS_DIR"),
        );
        let id = "bdc77b1e945ddddcd027dadb9dd93c23437ffc7aca6407b43b385fa1b53a225d";
        let object = dir.join(id);
        trust::signed_commit(
            &object,
            &dir.join("flathub.gpg"),
            "runtime/org.freedesktop.Platform.openh264/x86_64/2.0",
        )
        .unwrap();
        let commit = trust::commit_variant(std::fs::read(object.with_extension("commit")).unwrap());
        let signed = listed(&commit).unwrap();
        let own = glib::VariantDict::new(Some(&commit.child_value(0)))
            .lookup::<String>("xa.metadata")
            .unwrap()
            .unwrap();
        assert_eq!(
            declared(&trust::keyfile(own.as_bytes()).unwrap()).unwrap(),
            signed
        );
        for s in signed {
            println!("SOURCE {} {} {} {}", s.name, s.size, s.sha256, s.url);
        }
    }

    #[test]
    fn accepts_numbered_and_the_underscore_one_sets() {
        for (keys, count) in [
            (set(""), 1),
            (set("") + &set("1") + &set("12"), 3),
            (set("") + &set("_1") + "NoRuntime=true\n", 2),
        ] {
            assert_eq!(parse(&keys).unwrap().len(), count, "{keys}");
        }
    }

    #[test]
    fn refuses_partial_and_unknown_sets() {
        let one = set("_1");
        let mut bad: Vec<String> = one
            .lines()
            .map(|missing| set("") + &one.replace(&format!("{missing}\n"), ""))
            .collect();
        bad.extend([
            set("") + &set("_2"),
            set("") + &set("_01"),
            set("") + "installed-size_1=1\n",
            set("") + "future=1\n",
            "name3=f\n".to_owned(),
        ]);
        for keys in bad {
            assert!(parse(&keys).is_err(), "{keys}");
        }
    }

    #[test]
    #[ignore]
    fn lists_sources_from_environment() {
        std::env::var("POND_PM_SANDBOX").expect("run only by tests/flatpakref, inside its sandbox");
        let variable = |name: &str| std::env::var(name).expect(name);
        let cancel = gio::Cancellable::new();
        let metadata = std::fs::read(variable("POND_PM_METADATA")).unwrap();
        let sources = Commits::new(&cancel).unwrap().sources(
            (
                &variable("POND_PM_SOURCE_URL"),
                Path::new(&variable("POND_PM_KEYRING")),
            ),
            &variable("POND_PM_REF"),
            &variable("POND_PM_COMMIT"),
            &trust::keyfile(&metadata).unwrap(),
            &cancel,
        );
        match sources {
            Ok(sources) => {
                for s in sources {
                    println!("\nSOURCE {} {}", s.name, s.url);
                }
            }
            Err(e) => println!("\nREFUSE {e:#}"),
        }
    }
}
