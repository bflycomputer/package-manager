use std::{
    collections::HashSet,
    env, fs,
    os::unix::fs::symlink,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{ensure, Context, Result};

use super::{download::download, kernel::prepare_kernel};
use crate::managers::{flatpak, paru::lock};

pub(super) const CACHE: &str = "/var/cache/pacman/pkg";
const DATABASE: &str = "/var/cache/pond-pm/db";
pub(super) const PACKAGES: &str = "/var/cache/pond-pm/pkg";
pub(crate) const STAGED: &str = "/var/cache/pond-pm/staged";
pub(super) const WORK: &str = "/var/cache/pond-pm/work";

pub fn sync() -> Result<()> {
    let packages = sync_packages();
    let flatpaks = flatpak::update();
    packages.and(flatpaks)
}

fn sync_packages() -> Result<()> {
    fs::create_dir_all(DATABASE).context("creating the update database")?;
    fs::create_dir_all(PACKAGES).context("creating the update cache")?;
    let _syncing = lock(Path::new(PACKAGES))?;
    let _ = fs::remove_file(format!("{DATABASE}/db.lck"));
    let _ = symlink("/var/lib/pacman/local", format!("{DATABASE}/local"));

    run(pacman().arg("-Sy"))?;
    let pending = run(pacman()
        .args(["--cachedir", CACHE, "--cachedir", PACKAGES, "-Su", "--noconfirm"])
        .args(["--print", "--print-format", "%r %n %v %f %l"]))?;
    let installed = run(pacman().arg("-Q"))?;
    let rebuilt = download(&pending, &installed)?;

    let dkms = installed.lines().any(|package| package.starts_with("dkms "));
    let kernel: Vec<&str> = pending
        .lines()
        .filter(|line| !dkms && line.starts_with("pond linux-pond"))
        .filter_map(|line| line.split(' ').nth(3))
        .collect();
    if let Err(error) = prepare_kernel(&kernel) {
        eprintln!("preparing the kernel: {error:#}");
    }

    let _upgrading = lock(Path::new("/var/lib/pacman"))?;
    stage(&rebuilt)?;
    clean(&installed, &pending)
}

fn stage(rebuilt: &[String]) -> Result<()> {
    fs::create_dir(WORK).context("creating the work directory")?;
    let [index, lists] = ["pond-delta.db.tar", "sync"].map(|name| format!("{WORK}/{name}"));
    if rebuilt.is_empty() {
        fs::write(&index, [0; 10240])?;
    } else {
        run(Command::new("repo-add").args(["--quiet", &index]).args(rebuilt))?;
    }
    run(Command::new("cp").args(["-rp", &format!("{DATABASE}/sync"), &lists]))?;
    fs::rename(index, format!("{lists}/pond-delta.db"))?;
    run(Command::new("sync").args(["-f", &lists]))?;
    if Path::new(STAGED).exists() {
        fs::remove_dir_all(STAGED).context("removing the old staged update")?;
    }
    fs::rename(lists, STAGED)?;
    fs::remove_dir_all(WORK)?;
    Ok(())
}

fn clean(installed: &str, pending: &str) -> Result<()> {
    let pending = pending.lines().filter_map(|line| {
        let mut fields = line.split(' ').skip(1);
        Some(format!("{}-{}", fields.next()?, fields.next()?))
    });
    let kept: HashSet<String> = installed
        .lines()
        .map(|line| line.replace(' ', "-"))
        .chain(pending)
        .map(|package| package.replace(':', "_"))
        .collect();
    for entry in fs::read_dir(PACKAGES)? {
        let entry = entry?;
        let file = entry.file_name().to_string_lossy().replace(':', "_");
        let package = file.split(".pkg.tar").next().and_then(|name| name.rsplit_once('-'));
        if package.is_some_and(|(package, _)| kept.contains(package)) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub(super) fn pacman() -> Command {
    let config = env::var("PM_PACMAN_CONFIG").unwrap_or_else(|_| "/etc/pacman.conf".into());
    let mut command = Command::new("pacman");
    command.args(["--config", &config, "--dbpath", DATABASE, "--logfile", "/dev/null"]);
    command
}

pub(super) fn run(command: &mut Command) -> Result<String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output =
        command.stdin(Stdio::null()).output().with_context(|| format!("starting {program}"))?;
    ensure!(
        output.status.success(),
        "{program} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
