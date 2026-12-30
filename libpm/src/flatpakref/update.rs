//! Updates checked against the origin's verified ref list. `flatpak update` and libflatpak both
//! report success when the summary has a wrong signature and when the origin cannot be reached.
use anyhow::Result;
use libflatpak::{gio, prelude::*, Installation, InstalledRef, Transaction};

use super::Failure;

const NC: Option<&gio::Cancellable> = None;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateOutcome {
    Updated,
    UpToDate,
}

/// The commit the origin's verified summary lists for this ref now.
fn published(inst: &Installation, r: &InstalledRef) -> Result<String, Failure> {
    let full = r.format_ref();
    inst.drop_caches(NC).ok();
    let refs = inst
        .list_remote_refs_sync(&r.origin().unwrap_or_default(), NC)
        .map_err(|e| Failure::from_flatpak("update_failed", &e))?;
    refs.iter()
        .find(|x| x.format_ref() == full)
        .and_then(|x| x.commit())
        .map(|c| c.to_string())
        .ok_or_else(|| Failure::new("not_published", "the source no longer lists this ref"))
}

fn installed(inst: &Installation, full: &str) -> Result<InstalledRef, Failure> {
    inst.drop_caches(NC).ok();
    inst.list_installed_refs(NC)
        .map_err(|e| Failure::from_flatpak("internal", &e))?
        .into_iter()
        .find(|r| r.format_ref().is_some_and(|f| f == full))
        .ok_or_else(|| Failure::new("not_installed", format!("{full} is not installed")))
}

fn current(inst: &Installation, r: &InstalledRef) -> Result<(), Failure> {
    let listed = published(inst, r)?;
    if r.commit().is_some_and(|c| c == listed.as_str()) {
        Ok(())
    } else {
        Err(Failure::new(
            "not_applied",
            "the installed commit is not the published one",
        ))
    }
}

/// Updates one per-user ref. The origin must be readable and verified before and after,
/// and the installed commit must end up as the published one.
pub fn checked_user_update(full: &str) -> Result<UpdateOutcome, Failure> {
    let user = Installation::new_user(NC).map_err(|e| Failure::from_flatpak("internal", &e))?;
    let start = installed(&user, full)?;
    published(&user, &start)?;
    Transaction::for_installation(&user, NC)
        .and_then(|t| {
            // Without this a runtime installed system-wide counts as missing.
            t.add_default_dependency_sources();
            t.add_update(full, &[], None).and_then(|()| t.run(NC))
        })
        .map_err(|e| Failure::from_flatpak("update_failed", &e))?;
    let end = installed(&user, full)?;
    current(&user, &end)?;
    Ok(if end.commit() == start.commit() {
        UpdateOutcome::UpToDate
    } else {
        UpdateOutcome::Updated
    })
}

/// A ref and whether it is the published, verifiable commit.
pub type VerifiedRef = (String, Result<(), Failure>);

/// The same check for every per-user ref, for use after `flatpak update --user`.
/// A failed exit status of that command is still a failure.
pub fn verify_user_refs() -> Result<Vec<VerifiedRef>, Failure> {
    let internal = |e| Failure::from_flatpak("internal", &e);
    let user = Installation::new_user(NC).map_err(internal)?;
    user.drop_caches(NC).ok();
    Ok(user
        .list_installed_refs(NC)
        .map_err(internal)?
        .iter()
        .map(|r| {
            (
                r.format_ref().unwrap_or_default().to_string(),
                current(&user, r),
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandboxed() {
        std::env::var("POND_PM_SANDBOX").expect("run only by tests/flatpakref, inside its sandbox");
    }

    /// Run by tests/flatpakref, which is the only place Flatpak may be touched.
    #[test]
    #[ignore]
    fn checked_update_from_environment() {
        sandboxed();
        let full = std::env::var("POND_PM_UPDATE_REF").expect("POND_PM_UPDATE_REF");
        match checked_user_update(&full) {
            Ok(outcome) => println!("\nRESULT {outcome:?}"),
            Err(f) => println!("\nRESULT error {}", f.code),
        }
    }

    #[test]
    #[ignore]
    fn verify_refs_from_environment() {
        sandboxed();
        for (full, result) in verify_user_refs().map_err(|f| f.message).unwrap() {
            println!("\nVERIFY {full} {}", result.err().map_or("ok", |f| f.code));
        }
    }
}
