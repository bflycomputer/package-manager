//! The install itself: resolve, check every source, show the plan, run it.
use super::installations::root;
use std::{cell::RefCell, fs, path::Path, rc::Rc, time::Duration};

use anyhow::Context;
use libflatpak::{gio, glib, prelude::*, Installation, Transaction, TransactionOperationType};
use serde_json::{json, Value};

use super::{
    architecture, emit, extra_data,
    file::RefFile,
    installations::installations,
    is_installed,
    journal::{add_remote, lock, release_remote, set_hidden, Journal},
    review_file,
    session::Session,
    trust::{self, Source},
    unverifiable,
    walk::{self, Planned},
    Failure, Reviewed,
};
use crate::{install_status::InstallStatus, App, PackageSource};

const NC: Option<&gio::Cancellable> = None;

pub(super) fn install(path: &Path, sha256: &str, timeout: Duration) -> Result<Value, Failure> {
    let reviewed = review_file(path)?;
    if reviewed.sha256 != sha256 {
        return Err(Failure::new(
            "file_changed",
            "the file is not the one that was reviewed",
        ));
    }
    let state = glib::user_data_dir().join("pond-pm");
    let _lock = lock(&state)?;
    let journal = Journal(state.join("flatpakref.journal"));
    let user = Installation::new_user(NC).context("opening the user installation")?;
    journal
        .sweep(&user)
        .map_err(|e| Failure::new("cleanup_failed", format!("{e:#}")))?;
    let done = |result: &str| json!({"event": "done", "result": result, "app_id": reviewed.file.app_id, "branch": reviewed.file.branch});
    if is_installed(&reviewed.file.app_id)? {
        return Ok(done("already_installed"));
    }

    let session = Rc::new(Session::start(reviewed.sha256.clone(), timeout));
    emit(json!({"event": "resolving"}));
    let name = remote_name(&reviewed)?;
    let downloads = super::cancel::wake_downloads_on_cancel(&session.cancel);
    let result = attempt(&user, &reviewed, &name, &journal, &session);
    drop(downloads);
    let result = match result {
        Ok(()) => {
            let _ = fs::remove_file(&journal.0);
            Ok(done("installed"))
        }
        Err(mut failure) => {
            // Cancelling surfaces as whatever operation it interrupted.
            let interrupted = matches!(
                failure.code,
                "install_failed"
                    | "resolve_failed"
                    | "source_unreachable"
                    | "dependency_check_failed"
                    | "internal"
            );
            if session.cancel.is_cancelled() && interrupted {
                failure = Failure::new(
                    "cancelled",
                    "cancelled; anything already installed or updated remains",
                );
            }
            if let Some(overflow) = session.overflow() {
                failure = overflow;
            }
            if let Err(e) = journal.sweep(&user) {
                failure.message = format!("{}; cleanup will be retried: {e:#}", failure.message);
            }
            Err(failure)
        }
    };
    // If it is still there, it is there for the refs installed from it.
    let source = Source {
        url: reviewed.file.url.clone(),
        fingerprint: reviewed.fingerprint.clone(),
    };
    set_hidden(&user, &name, true, &source);
    result
}

/// The name of the remote for the reviewed file, unique to the app and source. The "-origin"
/// suffix lets Flatpak remove it with its last ref once it is hidden.
fn remote_name(reviewed: &Reviewed) -> Result<String, Failure> {
    let source = glib::compute_checksum_for_string(
        glib::ChecksumType::Sha256,
        format!("{} {}", reviewed.file.url, reviewed.fingerprint),
    )
    .context("computing SHA-256")?;
    Ok(format!(
        "pond-{}-{}-origin",
        reviewed.file.app_id,
        &source[..8]
    ))
}

/// The pinned Flathub key, from the system's `flathub` remote or, if the system has none yet,
/// from the definition Flatpak would create it from. Nothing is written to the system.
fn system_flathub_key(flathub: &Source) -> anyhow::Result<Vec<u8>> {
    let system = Installation::new_system(NC)?;
    system.drop_caches(NC).ok();
    if system.remote_by_name("flathub", NC).is_ok() {
        trust::trusted_remote(&system, "flathub", std::slice::from_ref(flathub))?;
        return Ok(fs::read(
            root(&system)?.join("repo/flathub.trustedkeys.gpg"),
        )?);
    }
    trust::shipped_flathub_key(&system, flathub)
}

/// Whether the app's runtime is neither installed nor offered by a trusted per-user remote.
fn needs_flathub(user: &Installation, runtime: &str, trusted: &[Source]) -> Result<bool, Failure> {
    if user.remote_by_name("flathub", NC).is_ok() {
        return Ok(false);
    }
    for installation in installations().map_err(unverifiable)? {
        let refs = installation
            .list_installed_refs(NC)
            .context("listing installed refs")?;
        if refs
            .iter()
            .any(|r| r.format_ref().is_some_and(|f| f == runtime))
        {
            return Ok(false);
        }
    }
    let offers = |name: &str| {
        trust::trusted_remote(user, name, trusted).is_ok()
            && user.list_remote_refs_sync(name, NC).is_ok_and(|refs| {
                refs.iter()
                    .any(|r| r.format_ref().is_some_and(|f| f == runtime))
            })
    };
    let remotes = user.list_remotes(NC).context("listing remotes")?;
    Ok(!remotes
        .iter()
        .filter_map(|r| r.name())
        .any(|name| offers(&name)))
}

fn permissions(metadata: &glib::KeyFile) -> Value {
    let mut all = serde_json::Map::new();
    for group in metadata.groups().iter().map(|g| g.as_str()) {
        let shown = matches!(
            group,
            "Context" | "Session Bus Policy" | "System Bus Policy" | "Environment" | "USB Devices"
        ) || group.starts_with("Policy ");
        if !shown {
            continue;
        }
        let values: serde_json::Map<String, Value> = metadata
            .keys(group)
            .iter()
            .flat_map(|keys| keys.iter())
            .map(|key| {
                let value = metadata
                    .value(group, key.as_str())
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                (key.as_str().to_owned(), Value::String(value))
            })
            .collect();
        all.insert(group.to_owned(), Value::Object(values));
    }
    Value::Object(all)
}

/// Adds `extra_data` to each operation, from the signed commit that the operation will install.
/// Any operation may carry some, whatever its metadata says, so every commit is checked.
fn list_extra_data(
    transaction: &Transaction,
    user: &Installation,
    operations: &mut [Value],
    cancel: &gio::Cancellable,
) -> Result<(), Failure> {
    let commits = extra_data::Commits::new(cancel).map_err(unverifiable)?;
    let repo = root(user).map_err(unverifiable)?.join("repo");
    for (operation, shown) in transaction.operations().iter().zip(operations) {
        let full = operation.get_ref().context("operation without a ref")?;
        let remote = operation.remote().context("operation without a remote")?;
        let commit = operation.commit().context("operation without a commit")?;
        let metadata = operation.metadata().context("operation without metadata")?;
        let url = user
            .remote_by_name(&remote, NC)
            .ok()
            .and_then(|r| r.url())
            .context("the remote has no URL")?;
        let keyring = repo.join(format!("{remote}.trustedkeys.gpg"));
        let sources = commits
            .sources((&url, &keyring), &full, &commit, &metadata, cancel)
            .map_err(|e| {
                unverifiable(e.context(format!("what {full} downloads cannot be verified")))
            })?;
        shown["extra_data"] = json!(sources);
    }
    Ok(())
}

/// Judges every operation and dependency, then asks for the final confirmation.
fn confirm_plan(
    transaction: &Transaction,
    user: &Installation,
    app: &str,
    trusted: &[Source],
    session: &Session,
    journal: &Journal,
) -> Result<(), Failure> {
    let mut refused = Vec::new();
    let mut planned = Vec::new();
    let mut operations = Vec::new();
    for operation in transaction.operations() {
        let full = operation
            .get_ref()
            .context("operation without a ref")?
            .to_string();
        let remote = operation.remote().unwrap_or_default().to_string();
        let kind = match operation.operation_type() {
            TransactionOperationType::Install => "install",
            TransactionOperationType::Update => "update",
            other => {
                refused.push(format!("unexpected {other:?} operation on {full}"));
                "other"
            }
        };
        if let Err(e) = trust::trusted_remote(user, &remote, trusted) {
            refused.push(format!("{full} would come from remote {remote}: {e:#}"));
        }
        operations.push(json!({
            "ref": full,
            "kind": kind,
            "remote": remote,
            "download_size": operation.download_size(),
            "installed_size": operation.installed_size(),
            // Only parts of the ref are fetched, such as some languages; the sizes are for all of it.
            "partial": !operation.subpaths().is_empty(),
        }));
        let metadata = operation
            .metadata()
            .map(|k| k.to_data().as_bytes().to_vec());
        planned.push(Planned { full, metadata });
    }
    let metadata = planned
        .iter()
        .find(|p| p.full == app)
        .and_then(|p| p.metadata.as_deref())
        .context("no metadata for the app")?;
    let metadata = trust::keyfile(metadata)?;
    refused.extend(walk::account(app, &metadata, Some(&planned), trusted).map_err(unverifiable)?);
    if !refused.is_empty() {
        return Err(Failure::untrusted(refused));
    }
    // Only now, so that nothing is fetched from a remote that was not judged trusted.
    list_extra_data(transaction, user, &mut operations, &session.cancel)?;

    let plan = json!({
        "event": "plan",
        "sha256": session.sha256,
        "operations": operations,
        "permissions": permissions(&metadata),
        "cancel_keeps_completed_operations": true,
        "timeout_seconds": session.timeout.as_secs(),
    });
    session.ask(plan, "confirm", None)?;
    for operation in transaction.operations() {
        let full = operation.get_ref().context("operation without a ref")?;
        if full != app && operation.operation_type() == TransactionOperationType::Install {
            let origin = operation.remote().context("operation without a remote")?;
            let commit = operation.commit().context("operation without a commit")?;
            journal.add(&format!("ref {full} {origin} {commit}"))?;
        }
    }
    Ok(())
}

fn attempt(
    user: &Installation,
    reviewed: &Reviewed,
    name: &str,
    journal: &Journal,
    session: &Rc<Session>,
) -> Result<(), Failure> {
    let RefFile {
        app_id,
        branch,
        url,
        key,
    } = &reviewed.file;
    let app = format!("app/{app_id}/{}/{branch}", architecture()?);
    let flathub = trust::flathub();
    let trusted = [
        Source {
            url: url.clone(),
            fingerprint: reviewed.fingerprint.clone(),
        },
        flathub.clone(),
    ];
    journal.add(&format!("app {app} {name}"))?;

    let added = add_remote(user, journal, name, &trusted[0], key)?;
    if added.is_none() {
        // An existing remote is only reused if it is exactly this source.
        trust::trusted_remote(user, name, &trusted[..1])
            .map_err(|e| Failure::new("remote_conflict", format!("{e:#}")))?;
        // Flatpak does not look for dependencies in a hidden remote.
        set_hidden(user, name, false, &trusted[0]);
    }

    let wanted =
        libflatpak::Ref::parse(&app).map_err(|e| Failure::from_flatpak("malformed", &e))?;
    // Offline, the metadata fetch only says "No such ref"; listing the refs gives the real reason.
    user.list_remote_refs_sync(name, Some(&session.cancel))
        .map_err(|e| Failure::from_flatpak("resolve_failed", &e))?;
    let metadata = user
        .fetch_remote_metadata_sync(name, &wanted, Some(&session.cancel))
        .map_err(|e| Failure::from_flatpak("resolve_failed", &e))?;
    let metadata = trust::keyfile(&metadata)?;
    let refused = walk::account(&app, &metadata, None, &trusted).map_err(unverifiable)?;
    if !refused.is_empty() {
        return Err(Failure::untrusted(refused));
    }

    // The marker of the Flathub remote, if this run adds it.
    let mut added_flathub = None;
    // Set when Flathub is needed but not added, to explain a resolution failure.
    let mut without_flathub = None;
    let runtime = metadata
        .string("Application", "runtime")
        .context("app names no runtime")?;
    if needs_flathub(user, &format!("runtime/{runtime}"), &trusted)? {
        match system_flathub_key(&flathub) {
            Err(e) => {
                without_flathub = Some(Failure::new(
                    "flathub_unavailable",
                    format!("the runtime needs Flathub, but the system definition cannot be used: {e:#}"),
                ));
            }
            Ok(flathub_key) => {
                let question = json!({
                    "event": "flathub_consent_required",
                    "sha256": session.sha256,
                    "name": "flathub",
                    "url": flathub.url,
                    "timeout_seconds": session.timeout.as_secs(),
                });
                if session.ask(question, "allow_flathub", Some("deny_flathub"))? {
                    // One added meanwhile is left as it is and judged like any other.
                    added_flathub = add_remote(user, journal, "flathub", &flathub, &flathub_key)?;
                } else {
                    without_flathub = Some(Failure::new(
                        "flathub_consent_denied",
                        "the runtime needs Flathub, which was not allowed",
                    ));
                }
            }
        }
    }

    let failure = Rc::new(RefCell::new(None::<Failure>));
    let card = Rc::new(RefCell::new(None::<InstallStatus>));
    let transaction = Transaction::for_installation(user, NC)
        .map_err(|e| Failure::from_flatpak("internal", &e))?;
    transaction.add_default_dependency_sources();
    transaction.connect_add_new_remote(|_, _, _, _, _| false);

    let chooser = (user.clone(), trusted.clone(), failure.clone());
    // libflatpak 0.7 does not wrap this signal.
    transaction.connect_local("choose-remote-for-ref", false, move |values| {
        let (user, trusted, failure) = &chooser;
        let wanted: String = values[2].get().expect("ref argument");
        let remotes: Vec<String> = values[3].get().expect("remotes argument");
        let pick = remotes.iter().position(|r| trust::trusted_remote(user, r, trusted).is_ok());
        if pick.is_none() {
            *failure.borrow_mut() = Some(Failure::untrusted(vec![format!(
                "{wanted} is offered only by remote(s) {remotes:?}, none of them the reviewed source or Flathub"
            )]));
        }
        Some(pick.map_or(-1, |i| i as i32).to_value())
    });
    {
        let (failure, card, user, app) = (failure.clone(), card.clone(), user.clone(), app.clone());
        let trusted = trusted.clone();
        let session = session.clone();
        let journal = Journal(journal.0.clone());
        let app_id = app_id.clone();
        transaction.connect_ready(move |transaction| {
            match confirm_plan(transaction, &user, &app, &trusted, &session, &journal) {
                Ok(()) => {
                    *card.borrow_mut() = Some(sidebar_card(&app_id));
                    true
                }
                Err(e) => {
                    *failure.borrow_mut() = Some(e);
                    false
                }
            }
        });
    }
    {
        let card = card.clone();
        transaction.connect_new_operation(move |transaction, operation, progress| {
            let operations = transaction.operations();
            let completed = operations.iter().position(|o| o == operation).unwrap_or(0);
            let total = operations.len().max(1);
            let full = operation.get_ref().unwrap_or_default().to_string();
            let report = card.borrow().as_ref().map(InstallStatus::progress);
            let last = std::cell::Cell::new(-1);
            let update = move |progress: &libflatpak::TransactionProgress| {
                let fraction =
                    (completed as f64 + f64::from(progress.progress()) / 100.0) / total as f64;
                if let Some(report) = &report {
                    report(fraction);
                }
                let percent = (fraction * 100.0) as i32;
                if last.replace(percent) != percent {
                    emit(json!({"event": "progress", "fraction": fraction, "ref": full}));
                }
            };
            progress.set_update_frequency(100);
            update(progress);
            progress.connect_changed(update);
        });
    }

    let result = transaction
        .add_install(name, &app, &[])
        .and_then(|()| transaction.run(Some(&session.cancel)));
    let result = result.map_err(|error| {
        failure
            .borrow_mut()
            .take()
            .or(without_flathub)
            .unwrap_or_else(|| Failure::from_flatpak("install_failed", &error))
    });
    if let Some(mut card) = card.borrow_mut().take() {
        match &result {
            Ok(()) => {
                card.rename(installed_name(user, app_id));
                card.finish(&anyhow::Ok(()));
            }
            Err(f) => card.finish::<()>(&Err(anyhow::anyhow!("{}", f.message))),
        }
    }
    result?;

    if let Some(marker) = added_flathub {
        release_remote(user, "flathub", &marker);
    }
    Ok(())
}

/// A readable name from the app ID, for the card while the app is installing. The card cannot
/// launch anything until `installed_name` has replaced it.
fn short_name(app_id: &str) -> String {
    let word = app_id
        .rsplit('.')
        .find(|part| {
            !matches!(
                part.to_ascii_lowercase().as_str(),
                "app" | "client" | "desktop"
            )
        })
        .unwrap_or(app_id);
    let mut letters = word.chars();
    letters
        .next()
        .map(|first| first.to_ascii_uppercase().to_string() + letters.as_str())
        .unwrap_or_else(|| app_id.to_owned())
}

/// The card launches the app whose name it shows, so after the install it may only show the name
/// of this app's own launcher entry. Without a usable entry it shows the app ID.
fn installed_name(user: &Installation, app_id: &str) -> String {
    root(user)
        .ok()
        .and_then(|dir| {
            entry_name(&dir.join(format!("exports/share/applications/{app_id}.desktop")))
        })
        .unwrap_or_else(|| app_id.to_owned())
}

/// The name of a launcher entry that the sidebar can launch.
fn entry_name(path: &Path) -> Option<String> {
    const GROUP: &str = "Desktop Entry";
    let entry = glib::KeyFile::new();
    entry.load_from_file(path, glib::KeyFileFlags::NONE).ok()?;
    let set = |key| entry.boolean(GROUP, key).unwrap_or(false);
    if set("Terminal") || set("NoDisplay") || set("Hidden") {
        return None;
    }
    let name = entry.locale_string(GROUP, "Name", None).ok()?;
    (!name.trim().is_empty()).then(|| name.to_string())
}

fn sidebar_card(app_id: &str) -> InstallStatus {
    let app = App {
        id: 0,
        name: short_name(app_id),
        description: String::new(),
        package_source: PackageSource {
            manager: "flatpak".into(),
            package: app_id.to_owned(),
        },
        traffic: 0,
        icon: None,
    };
    InstallStatus::start(&app, "installing", "installed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names_come_from_the_app_id() {
        assert_eq!(short_name("org.gnome.Calculator"), "Calculator");
        assert_eq!(short_name("org.mozilla.firefox"), "Firefox");
        assert_eq!(short_name("org.telegram.desktop"), "Telegram");
    }

    #[test]
    fn only_a_launchable_entry_names_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.desktop");
        let name = |extra: &str| {
            fs::write(&path, format!("[Desktop Entry]\nName=Calculator\n{extra}")).unwrap();
            entry_name(&path)
        };
        assert_eq!(name("").as_deref(), Some("Calculator"));
        assert_eq!(name("Terminal=true\n"), None);
        assert_eq!(name("NoDisplay=true\n"), None);
        assert_eq!(name("Hidden=true\n"), None);
        assert_eq!(entry_name(&dir.path().join("absent.desktop")), None);
    }
}
