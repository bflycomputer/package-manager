//! What a run is about to change, so that an unfinished one can be cleaned up, and the lock.
use super::installations::root;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::Context;
use libflatpak::{gio, glib, prelude::*, Installation};
use serde_json::json;

use super::{
    emit,
    trust::{self, Source},
    Failure,
};

const NC: Option<&gio::Cancellable> = None;

/// Kills the process at a named point, so that tests can reach narrow windows.
#[cfg(feature = "flatpakref-test-seam")]
fn abort_at(point: &str) {
    if std::env::var("POND_PM_TEST_ABORT").is_ok_and(|p| p == point) {
        std::process::abort();
    }
}

#[cfg(not(feature = "flatpakref-test-seam"))]
fn abort_at(_: &str) {}

/// Waits at a named point until the test removes the file, so that it can change a remote there.
#[cfg(feature = "flatpakref-test-seam")]
fn pause_at(point: &str) {
    let pause = std::env::var("POND_PM_TEST_PAUSE").unwrap_or_default();
    let Some((name, file)) = pause.split_once(':') else {
        return;
    };
    if name == point && fs::write(file, "").is_ok() {
        while Path::new(file).exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[cfg(not(feature = "flatpakref-test-seam"))]
fn pause_at(_: &str) {}

/// What this run is about to change, written before changing it, so that an unfinished
/// run can be cleaned up immediately or by the next one.
pub(super) struct Journal(pub(super) PathBuf);

impl Journal {
    pub(super) fn add(&self, line: &str) -> anyhow::Result<()> {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.0)?;
        writeln!(file, "{line}")?;
        file.sync_all()?;
        Ok(())
    }

    /// Unless the app did get installed, reports the journaled refs that are still installed. Then
    /// removes the journaled remotes that have no ref at all. No ref is ever removed: another
    /// process can replace one with an identical one at any moment, and Flatpak offers no lock that
    /// would cover both checking who installed it and removing it. The journal is kept until the
    /// report has been written.
    pub(super) fn sweep(&self, user: &Installation) -> anyhow::Result<()> {
        let text = match fs::read_to_string(&self.0) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                let aside = self.0.with_extension("journal.corrupt");
                fs::rename(&self.0, &aside).context("setting the journal aside")?;
                anyhow::bail!(
                    "the record of an earlier unfinished install was unreadable and has been \
                     set aside as {}; check for leftover pond- remotes, then try again",
                    aside.display()
                );
            }
            Err(e) => return Err(e).context("reading the journal"),
        };
        user.drop_caches(NC).ok();
        let field = |k: &str| {
            text.lines()
                .filter_map(|l| l.strip_prefix(k))
                .collect::<Vec<_>>()
        };
        let present = user.list_installed_refs(NC)?;
        let find = |full: &str| {
            present
                .iter()
                .find(|r| r.format_ref().is_some_and(|f| f == full))
        };
        // The same app installed from somewhere else does not mean that this run finished.
        let finished = field("app ").iter().any(|line| {
            line.split_once(' ').is_some_and(|(app, origin)| {
                find(app).is_some_and(|r| r.origin().is_some_and(|o| o == origin))
            })
        });
        let (mut reported, mut complete) = (true, true);
        if !finished {
            let (mut left, mut changed) = (Vec::new(), Vec::new());
            for line in field("ref ") {
                let mut part = line.split(' ');
                let (Some(full), Some(origin), Some(commit)) =
                    (part.next(), part.next(), part.next())
                else {
                    continue;
                };
                let Some(now) = find(full) else {
                    continue;
                };
                let from = now.origin().unwrap_or_default().to_string();
                if from == origin && now.commit().is_some_and(|c| c == commit) {
                    left.push((full, origin));
                } else {
                    changed.push((full, from));
                }
            }
            reported = report_leftovers(&left, &changed);
            let summaries = root(user)?.join("repo/tmp/cache/summaries");
            for (name, marker, source) in field("remote ").into_iter().filter_map(remote_line) {
                pause_at(&format!("remove-{name}"));
                // Removing a remote also deletes what was downloaded from it and not yet installed.
                user.drop_caches(NC).ok();
                let used = user
                    .list_installed_refs(NC)?
                    .iter()
                    .any(|r| r.origin().is_some_and(|o| o == name));
                if used || has_refs(&root(user)?.join("repo/refs/remotes").join(name)) {
                    continue;
                }
                // Only the remote this run added, still pointing where it did.
                if trust::may_be_source(user, name, &source) && still_marked(user, name, marker) {
                    complete &= user.remove_remote(name, NC).is_ok();
                } else if user.remote_by_name(name, NC).is_ok() {
                    continue;
                }
                for entry in fs::read_dir(&summaries).into_iter().flatten().flatten() {
                    let cached = entry.file_name().to_string_lossy().into_owned();
                    if cached.starts_with(&format!("{name}-"))
                        || cached.starts_with(&format!("{name}."))
                    {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
        // Best effort: only reclaims objects that no ref needs.
        if let Err(e) = commit_staged(user) {
            let _ = writeln!(std::io::stderr(), "pm: staged downloads stay: {e:#}");
        }
        let _ = user.prune_local_repo(NC);
        anyhow::ensure!(
            complete,
            "a remote of an unfinished install could not be removed"
        );
        // Of what stays of ours, Flathub becomes an ordinary remote and the other is hidden.
        for (name, marker, source) in field("remote ").into_iter().filter_map(remote_line) {
            if name == "flathub" {
                release_remote(user, name, marker);
            } else {
                set_hidden(user, name, true, &source);
            }
        }
        anyhow::ensure!(
            reported,
            "what stayed installed could not be reported, so its record is kept"
        );
        fs::remove_file(&self.0).context("removing the journal")
    }
}

/// OSTree keeps what an interrupted download finished in a staging directory until some transaction
/// commits it, so it piles up over repeated failures. An empty commit on no ref is such a
/// transaction: under OSTree's own lock on the directory, it moves those objects to where pruning
/// removes the ones that no ref needs.
fn commit_staged(user: &Installation) -> anyhow::Result<()> {
    let empty = tempfile::tempdir().context("creating a temporary directory")?;
    let status = Command::new("ostree")
        .arg(format!("--repo={}", root(user)?.join("repo").display()))
        .args(["commit", "--orphan", "--canonical-permissions"])
        .arg(format!("--tree=dir={}", empty.path().display()))
        .stdout(Stdio::null())
        .status()
        .context("starting ostree")?;
    anyhow::ensure!(status.success(), "ostree commit failed ({status})");
    Ok(())
}

/// The name, marker and source in a journaled remote.
fn remote_line(line: &str) -> Option<(&str, &str, Source)> {
    let mut part = line.split(' ');
    let (name, marker) = (part.next()?, part.next()?);
    let source = Source {
        url: part.next()?.to_owned(),
        fingerprint: part.next()?.to_owned(),
    };
    Some((name, marker, source))
}

/// Whether any app or runtime ref, installed or only downloaded, is under this directory of a
/// remote's refs. True if that cannot be told.
fn has_refs(remote: &Path) -> bool {
    fn any_file(directory: &Path) -> bool {
        match fs::read_dir(directory) {
            Ok(mut entries) => entries.any(|entry| {
                entry.map_or(true, |e| {
                    !e.file_type().is_ok_and(|t| t.is_dir()) || any_file(&e.path())
                })
            }),
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        }
    }
    ["app", "runtime"]
        .iter()
        .any(|kind| any_file(&remote.join(kind)))
}

/// Tells the caller which refs of an unfinished run are installed: `left` as it planned them, with
/// their origins, and `changed` with the origins they have now. False if that could not be written.
fn report_leftovers(left: &[(&str, &str)], changed: &[(&str, String)]) -> bool {
    if left.is_empty() && changed.is_empty() {
        return true;
    }
    let refs: Vec<&str> = left.iter().map(|(full, _)| *full).collect();
    let mut remotes: Vec<&str> = left.iter().map(|(_, origin)| *origin).collect();
    remotes.sort_unstable();
    remotes.dedup();
    let mut message =
        "an install did not finish. Pond removes nothing that is installed, because it \
                       cannot tell whether it installed it or whether anything else needs it."
            .to_owned();
    if !changed.is_empty() {
        let list: Vec<String> = changed
            .iter()
            .map(|(full, origin)| format!("{full} (now from {origin})"))
            .collect();
        message += &format!(
            " These were in its plan but have since been updated or replaced, so look before \
             removing them: {}.",
            list.join(", ")
        );
    }
    if !refs.is_empty() {
        let list = refs.join(" ");
        message += &format!(
            " These were in its plan and are installed now: {list}. If nothing needs them, run: \
             flatpak uninstall --user --no-related {list}"
        );
    }
    let changed: Vec<&str> = changed.iter().map(|(full, _)| *full).collect();
    emit(json!({
        "event": "leftovers",
        "refs": refs,
        "remotes": remotes,
        "changed": changed,
        "message": message,
    }))
}

/// One install at a time per user. The lock is released when the file is closed.
pub(super) fn lock(directory: &Path) -> Result<fs::File, Failure> {
    fs::create_dir_all(directory).context("creating the state directory")?;
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("flatpakref.lock"))
        .context("opening the lock file")?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => {
            Err(Failure::new("busy", "another install is running"))
        }
        Err(fs::TryLockError::Error(e)) => Err(anyhow::Error::from(e).context("locking").into()),
    }
}

/// Changes one setting of a remote that libflatpak has no setter for.
fn remote_option(user: &Installation, name: &str, change: &[&str]) -> anyhow::Result<()> {
    let status = Command::new("ostree")
        .arg(format!("--repo={}", root(user)?.join("repo").display()))
        .arg("config")
        .arg(format!("--group=remote \"{name}\""))
        .args(change)
        .stdout(Stdio::null())
        .status()
        .context("starting ostree")?;
    anyhow::ensure!(status.success(), "ostree config failed ({status})");
    user.drop_caches(NC)?;
    Ok(())
}

/// What the comment of every remote added here starts with.
const MARK: &str = "pond-pm:";

fn marked(remote: &libflatpak::Remote, marker: &str) -> bool {
    remote.comment().is_some_and(|c| c == marker)
}

/// Whether the remote, read again now, still carries this marker.
fn still_marked(user: &Installation, name: &str, marker: &str) -> bool {
    user.drop_caches(NC).ok();
    user.remote_by_name(name, NC)
        .is_ok_and(|r| marked(&r, marker))
}

/// Hides a remote added by this or an earlier run from software centers, or shows it again so that
/// Flatpak will look in it for dependencies. Any other remote, and one that no longer has the URL
/// and key of `source`, is left alone. Best effort.
pub(super) fn set_hidden(user: &Installation, name: &str, hidden: bool, source: &Source) {
    pause_at(&format!("hide-{name}"));
    user.drop_caches(NC).ok();
    if !trust::may_be_source(user, name, source) {
        return;
    }
    // Read last: writing an object for a remote deleted since would leave a stub of it.
    user.drop_caches(NC).ok();
    let Ok(remote) = user.remote_by_name(name, NC) else {
        return;
    };
    if !remote.comment().is_some_and(|c| c.starts_with(MARK))
        || !remote.url().is_some_and(|u| u == source.url.as_str())
    {
        return;
    }
    remote.set_noenumerate(hidden);
    if let Err(e) = user.modify_remote(&remote, NC) {
        // eprintln! would panic if the caller had gone away.
        let _ = writeln!(
            std::io::stderr(),
            "pm: could not change remote {name}: {}",
            e.message()
        );
    }
}

/// Removes what marks a remote as this run's, once it is there to stay. Best effort.
pub(super) fn release_remote(user: &Installation, name: &str, marker: &str) {
    pause_at(&format!("release-{name}"));
    // The marker goes last, as it is what shows that the other two are this run's to remove.
    for key in ["xa.comment-is-set", "url-is-set", "xa.comment"] {
        if !still_marked(user, name, marker) {
            return;
        }
        let _ = remote_option(user, name, &["unset", key]);
    }
}

/// Adds a remote unless one of that name exists, which is never modified. Returns the marker of
/// the one added.
pub(super) fn add_remote(
    user: &Installation,
    journal: &Journal,
    name: &str,
    source: &Source,
    key: &[u8],
) -> Result<Option<String>, Failure> {
    // libflatpak checks a cached configuration and would overwrite a remote added since.
    user.drop_caches(NC)
        .map_err(|e| Failure::from_flatpak("internal", &e))?;
    if let Ok(remote) = user.remote_by_name(name, NC) {
        // One an earlier run of ours left is journaled again, so that the sweep sees to it.
        if let Some(marker) = remote.comment().filter(|c| c.starts_with(MARK)) {
            journal.add(&format!(
                "remote {name} {marker} {} {}",
                source.url, source.fingerprint
            ))?;
        }
        return Ok(None);
    }
    // Proves ownership: someone else's remote can have the same name, URL and key.
    let marker = format!("{MARK}{}", glib::uuid_string_random());
    let remote = libflatpak::Remote::new(name);
    remote.set_url(&source.url);
    remote.set_gpg_verify(true);
    remote.set_gpg_key(&glib::Bytes::from(key));
    remote.set_comment(&marker);
    // Written first, so that even a half-added remote can be removed.
    journal.add(&format!(
        "remote {name} {marker} {} {}",
        source.url, source.fingerprint
    ))?;
    abort_at(&format!("before-add-remote-{name}"));
    pause_at(&format!("add-{name}"));
    user.drop_caches(NC)
        .map_err(|e| Failure::from_flatpak("internal", &e))?;
    if user.remote_by_name(name, NC).is_ok() {
        return Ok(None);
    }
    user.add_remote(&remote, false, NC)
        .map_err(|e| Failure::from_flatpak("install_failed", &e))?;
    // Otherwise the repository's own metadata may replace the comment or redirect the URL, and
    // the sweep would no longer know the remote as ours. Nothing reads that metadata before here.
    pause_at(&format!("pin-{name}"));
    for key in ["xa.comment-is-set", "url-is-set"] {
        if !still_marked(user, name, &marker) {
            return Err(Failure::new(
                "remote_conflict",
                format!("the remote {name} was changed while it was being added"),
            ));
        }
        remote_option(user, name, &["set", key, "true"])?;
    }
    abort_at(&format!("after-add-remote-{name}"));
    Ok(Some(marker))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    /// Run by tests/flatpakref: one step of the journal against the sandbox's user installation.
    #[test]
    #[ignore]
    fn journal_step_from_environment() {
        std::env::var("POND_PM_SANDBOX").expect("run only by tests/flatpakref, inside its sandbox");
        let variable = |name: &str| std::env::var(name).expect(name);
        let state = PathBuf::from(variable("POND_PM_STATE_DIR"));
        fs::create_dir_all(&state).unwrap();
        let journal = Journal(state.join("flatpakref.journal"));
        let user = Installation::new_user(NC).unwrap();
        // Events join the lines printed here.
        let events = std::io::stdout().as_fd().try_clone_to_owned().unwrap();
        let _ = crate::flatpakref::EVENTS.set(events.into());
        if variable("POND_PM_STEP") == "sweep" {
            match journal.sweep(&user) {
                Ok(()) => println!("\nSWEEP ok"),
                Err(e) => println!("\nSWEEP failed: {e:#}"),
            }
            return;
        }
        let source = trust::Source {
            url: variable("POND_PM_SOURCE_URL"),
            fingerprint: variable("POND_PM_SOURCE_FPR"),
        };
        let key = fs::read(variable("POND_PM_KEYRING")).unwrap();
        let added = add_remote(&user, &journal, &variable("POND_PM_NAME"), &source, &key).unwrap();
        println!("\nADDED {}", added.is_some());
    }
}
