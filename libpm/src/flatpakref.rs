//! Per-user installation of a downloaded `.flatpakref`, behind `pm flatpakref`.
//! The JSON-lines protocol is described in `libpm/flatpakref-protocol.md`.
mod cancel;
mod extra_data;
mod file;
mod install_flow;
mod installations;
mod journal;
mod session;
mod trust;
mod update;
mod walk;

#[cfg(all(feature = "flatpakref-test-seam", not(debug_assertions)))]
compile_error!("flatpakref-test-seam must never be part of a release build");

use std::{
    ffi::OsString,
    fs,
    io::Write,
    os::{
        fd::{AsFd, AsRawFd},
        unix::process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
    sync::OnceLock,
    time::Duration,
};

use anyhow::Context;
use libflatpak::{gio, glib, prelude::*};
use serde_json::{json, Value};

pub use update::{checked_user_update, verify_user_refs, UpdateOutcome, VerifiedRef};

use crate::App;
use file::RefFile;
use install_flow::install;
use installations::installations;

const NC: Option<&gio::Cancellable> = None;

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(600);

/// An error with a stable code. `refusals` explains `untrusted_dependency`.
#[derive(Debug)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
    pub refusals: Vec<String>,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            refusals: Vec::new(),
        }
    }

    fn untrusted(refusals: Vec<String>) -> Self {
        let message = format!(
            "not every dependency comes from a trusted source: {}",
            refusals.join("; ")
        );
        Self {
            code: "untrusted_dependency",
            message,
            refusals,
        }
    }

    /// libflatpak has no error kind for these, so the English message is matched.
    fn from_flatpak(fallback: &'static str, error: &glib::Error) -> Self {
        let text = error.message();
        let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
        let code = if has(&["GPG", "ignature"]) {
            "signature"
        } else if has(&["connect", "resolve", "imeout"]) {
            "source_unreachable"
        } else {
            fallback
        };
        Self::new(code, text)
    }
}

/// A dependency that cannot be checked is refused like an untrusted one.
fn unverifiable(error: anyhow::Error) -> Failure {
    let reason = format!("the dependency check failed: {error:#}");
    Failure {
        code: "dependency_check_failed",
        message: reason.clone(),
        refusals: vec![reason],
    }
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::new("internal", format!("{error:#}"))
    }
}

/// The caller's end of stdout, kept apart from whatever libraries print.
static EVENTS: OnceLock<fs::File> = OnceLock::new();

/// libflatpak and GLib print warnings to stdout, which would corrupt the protocol.
fn reserve_stdout() -> std::io::Result<()> {
    let events = std::io::stdout().as_fd().try_clone_to_owned()?;
    nix::unistd::dup2(std::io::stderr().as_raw_fd(), std::io::stdout().as_raw_fd())?;
    let _ = EVENTS.set(events.into());
    Ok(())
}

/// Writes one event, and says whether it could. A closed pipe does not stop anything: a confirmed
/// install finishes without its reader.
fn emit(event: Value) -> bool {
    EVENTS
        .get()
        .is_none_or(|mut out| out.write_all(format!("{event}\n").as_bytes()).is_ok())
}

/// Entry point for `pm flatpakref`. Returns the exit status.
pub fn cli(args: &[OsString]) -> i32 {
    if let Err(e) = reserve_stdout() {
        eprintln!("pm: cannot set up the output: {e}");
        return 1;
    }
    match run(args) {
        Ok(event) => {
            emit(event);
            0
        }
        Err(f) => {
            emit(
                json!({"event": "error", "code": f.code, "message": f.message, "refusals": f.refusals}),
            );
            1
        }
    }
}

fn run(args: &[OsString]) -> Result<Value, Failure> {
    if nix::unistd::geteuid().is_root() {
        return Err(Failure::new(
            "root_refused",
            "pm flatpakref installs for one user and refuses to run as root",
        ));
    }
    let usage = || {
        Failure::new(
            "usage",
            "pm flatpakref inspect <file> | install <file> --sha256 <hex> [--confirm-timeout <seconds>] \
             | launch <app-id> [--branch <branch>]",
        )
    };
    let mut args = args.iter();
    let command = args.next().ok_or_else(usage)?;
    let target = args.next().ok_or_else(usage)?;
    let mut options = std::collections::HashMap::new();
    while let Some(name) = args.next() {
        let value = args.next().and_then(|v| v.to_str()).ok_or_else(usage)?;
        options.insert(name.to_str().ok_or_else(usage)?, value);
    }
    let only = |allowed: &[&str]| {
        options
            .keys()
            .all(|k| allowed.contains(k))
            .then_some(())
            .ok_or_else(usage)
    };
    let text = || target.to_str().ok_or_else(usage);
    match command.to_str().ok_or_else(usage)? {
        "inspect" => only(&[]).and_then(|()| inspect(Path::new(target))),
        "install" => {
            only(&["--sha256", "--confirm-timeout"])?;
            let sha256 = options.get("--sha256").ok_or_else(usage)?;
            let timeout = match options.get("--confirm-timeout") {
                Some(seconds) => Duration::from_secs(seconds.parse().map_err(|_| usage())?),
                None => CONFIRM_TIMEOUT,
            };
            install(Path::new(target), sha256, timeout)
        }
        "launch" => {
            only(&["--branch"]).and_then(|()| launch(text()?, options.get("--branch").copied()))
        }
        _ => Err(usage()),
    }
}

struct Reviewed {
    file: RefFile,
    sha256: String,
    fingerprint: String,
}

fn review_file(path: &Path) -> Result<Reviewed, Failure> {
    let data = file::read(path)?;
    let parsed = file::parse(&data)?;
    let scratch = tempfile::NamedTempFile::new().context("creating a temporary file")?;
    fs::write(scratch.path(), &parsed.key).context("writing the key")?;
    let mut keys = file::fingerprints(scratch.path())?;
    if keys.len() != 1 {
        return Err(Failure::new(
            "bad_key",
            "GPGKey does not hold exactly one public key",
        ));
    }
    let sha256 = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &data)
        .context("computing SHA-256")?;
    Ok(Reviewed {
        sha256: sha256.to_string(),
        fingerprint: keys.remove(0),
        file: parsed,
    })
}

fn is_installed(app_id: &str) -> Result<bool, Failure> {
    for installation in installations().map_err(unverifiable)? {
        let apps = installation
            .list_installed_refs_by_kind(libflatpak::RefKind::App, NC)
            .context("listing installed apps")
            .map_err(unverifiable)?;
        if apps.iter().any(|a| a.name().is_some_and(|n| n == app_id)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn architecture() -> Result<String, Failure> {
    Ok(libflatpak::default_arch()
        .context("determining the architecture")?
        .to_string())
}

/// Offline: does not install an app or add a remote. Reading a system installation may initialize its Flatpak repository.
fn inspect(path: &Path) -> Result<Value, Failure> {
    let reviewed = review_file(path)?;
    let catalog: Vec<App> =
        serde_json::from_slice(crate::CATALOG).context("parsing catalog.json")?;
    let in_catalog = catalog.iter().any(|a| {
        a.package_source.manager == "flatpak" && a.package_source.package == reviewed.file.app_id
    });
    Ok(json!({
        "event": "inspected",
        "sha256": reviewed.sha256,
        "app_id": reviewed.file.app_id,
        "branch": reviewed.file.branch,
        "arch": architecture()?,
        "url": reviewed.file.url,
        "key_fingerprint": reviewed.fingerprint,
        "publisher_verified": false,
        "installed": is_installed(&reviewed.file.app_id)?,
        "in_catalog": in_catalog,
    }))
}

fn launch(app_id: &str, branch: Option<&str>) -> Result<Value, Failure> {
    if !file::is_app_id(app_id) || !branch.is_none_or(file::is_branch) {
        return Err(Failure::new("usage", "not an app ID or branch"));
    }
    if !is_installed(app_id)? {
        return Err(Failure::new(
            "not_installed",
            format!("{app_id} is not installed"),
        ));
    }
    let mut command = Command::new("flatpak");
    command.arg("run");
    if let Some(branch) = branch {
        command.arg(format!("--branch={branch}"));
    }
    let mut child = command
        .arg(app_id)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Failure::new("launch_failed", format!("starting Flatpak: {e}")))?;
    // Catches a launch that fails at once; a running app is left alone.
    for _ in 0..20 {
        match child.try_wait().context("waiting for Flatpak")? {
            Some(status) if !status.success() => {
                return Err(Failure::new(
                    "launch_failed",
                    format!("flatpak run failed ({status})"),
                ));
            }
            Some(_) => break,
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    Ok(json!({"event": "done", "result": "launched", "app_id": app_id}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_errors_by_message() {
        let code = |m: &str| {
            Failure::from_flatpak("x", &glib::Error::new(gio::IOErrorEnum::Failed, m)).code
        };
        assert_eq!(
            code("Can't check signature: public key not found"),
            "signature"
        );
        assert_eq!(code("[7] Couldn't connect to server"), "source_unreachable");
        assert_eq!(code("something else"), "x");
    }
}
