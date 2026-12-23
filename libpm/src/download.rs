use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    os::unix::fs::symlink,
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    process::{Command, Stdio},
};

use ::nix::{
    libc::_exit,
    sched::{unshare, CloneFlags},
    sys::{
        prctl::set_no_new_privs,
        resource::{setrlimit, Resource},
        wait::{waitpid, WaitStatus},
    },
    unistd::{fork, setgid, setgroups, setuid, ForkResult, User},
};
use anyhow::{ensure, Context, Result};

use crate::{delta::apply_delta, kernels::prepare_kernels, paru::lock};

const DELTAS: &str = "https://repo.butterfly.so/deltas";
pub(crate) const CACHE: &str = "/var/cache/pacman/pkg";
const DATABASE: &str = "/var/cache/pond-pm/db";
pub(crate) const PACKAGES: &str = "/var/cache/pond-pm/pkg";
const WORK: &str = "/var/cache/pond-pm/work";
const MAX_SIZE: u64 = 1 << 30;
pub(crate) const CONFIG: &str = "/usr/share/pond-pm/pacman.conf";
const DOWNLOAD_CONFIG: &str = "/usr/share/pond-pm/pacman-download.conf";

struct Update<'a> {
    repository: &'a str,
    name: &'a str,
    version: &'a str,
    file: &'a str,
}

pub fn download_updates() -> Result<()> {
    fs::create_dir_all(DATABASE).context("creating the update database")?;
    fs::create_dir_all(PACKAGES).context("creating the update cache")?;
    let _ = fs::remove_file(format!("{DATABASE}/db.lck"));
    let _ = symlink("/var/lib/pacman/local", format!("{DATABASE}/local"));

    run(pacman().arg("-Sy"))?;
    let pending = run(pacman()
        .args(["--cachedir", CACHE, "--cachedir", PACKAGES, "-Su", "--noconfirm"])
        .args(["--print", "--print-format", "%r %n %v %f %l"]))?;
    let locked = lock(Path::new("/var/lib/pacman"))?;
    let installed = run(pacman().arg("-Q"))?;
    clean(&installed, &pending)?;
    drop(locked);
    let installed: HashMap<&str, &str> =
        installed.lines().filter_map(|line| line.split_once(' ')).collect();

    let mut remaining = Vec::new();
    let mut kernels = Vec::new();
    for line in pending.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let [repository, name, version, file, location] = fields[..] else {
            continue;
        };
        if repository == "pond" && name.starts_with("linux-pond") && !installed.contains_key("dkms") {
            kernels.push(file);
        }
        let update = Update { repository, name, version, file };
        if location.starts_with("file:") || Path::new(&update.rebuilt()).exists() {
            continue;
        }
        let rebuilt = installed.get(name).map_or(Ok(false), |version| update.rebuild(version));
        if let Err(error) = &rebuilt {
            eprintln!("{name}: {error:#}");
        }
        if !rebuilt.unwrap_or(false) {
            remaining.push(format!("{repository}/{name}"));
        }
    }
    let _ = fs::remove_dir_all(WORK);
    if !remaining.is_empty() {
        run(pacman().args(["--cachedir", PACKAGES, "-Swdd", "--noconfirm"]).args(remaining))?;
    }
    if let Err(error) = prepare_kernels(&kernels) {
        eprintln!("preparing the kernels: {error:#}");
    }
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

impl Update<'_> {
    fn rebuilt(&self) -> String {
        format!("{PACKAGES}/{}", self.file.trim_end_matches(".zst"))
    }

    fn rebuild(&self, installed: &str) -> Result<bool> {
        let suffix = self.file.rsplit('-').next().unwrap_or_default();
        let mut old = format!("{}-{installed}-{suffix}", self.name);
        if !self.file.contains(':') {
            old = old.replace(':', "_");
        }
        let packages = [
            format!("{PACKAGES}/{}", old.trim_end_matches(".zst")),
            format!("{PACKAGES}/{old}"),
            format!("{CACHE}/{old}"),
        ];
        let Some(package) = packages.into_iter().find(|path| Path::new(path).exists()) else {
            return Ok(false);
        };

        let _ = fs::remove_dir_all(WORK);
        fs::create_dir(WORK).context("creating the work directory")?;
        let [delta, mut base, new, signature] =
            ["delta", "old.tar", "new.tar", "new.tar.sig"].map(|name| format!("{WORK}/{name}"));
        let source = format!("{DELTAS}/{}/{}", self.repository, self.file);
        let downloaded = Command::new("curl")
            .args(["-sfL", "--fail-early", "--connect-timeout", "20"])
            .args(["--speed-limit", "1024", "--speed-time", "60"])
            .args(["--max-filesize", &MAX_SIZE.to_string()])
            .args(["-o", &delta, &format!("{source}/{old}.bsdiff")])
            .args(["-o", &signature])
            .arg(format!("{source}/{}.sig", self.file.trim_end_matches(".zst")))
            .stdin(Stdio::null())
            .status()
            .context("starting curl")?;
        if !downloaded.success() {
            return Ok(false);
        }

        if package.ends_with(".zst") {
            let (package, unpacked) = (File::open(&package)?, create(&base)?);
            sandboxed(|| Ok(zstd::stream::copy_decode(package, unpacked)?))?;
        } else {
            base = package;
        }
        let (old, patch, rebuilt) = (File::open(&base)?, File::open(&delta)?, create(&new)?);
        sandboxed(|| apply_delta(&old, &patch, &rebuilt))?;
        run(Command::new("pacman-key").args(["--verify", &signature, &new]))?;
        let package = run(Command::new("pacman").args(["-Qp", &new]))?;
        ensure!(
            package.trim() == format!("{} {}", self.name, self.version),
            "the rebuilt package is {}",
            package.trim()
        );
        File::open(&new)?.sync_all()?;
        fs::rename(&signature, format!("{}.sig", self.rebuilt()))?;
        fs::rename(&new, self.rebuilt())?;
        Ok(true)
    }
}

fn sandboxed(work: impl FnOnce() -> Result<()>) -> Result<()> {
    let user = User::from_name("alpm")?.context("the alpm user is missing")?;
    // SAFETY: only call this while the process has a single thread.
    if let ForkResult::Parent { child } = unsafe { fork()? } {
        let status = waitpid(child, None)?;
        ensure!(status == WaitStatus::Exited(child, 0), "the sandbox failed ({status:?})");
        return Ok(());
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        setrlimit(Resource::RLIMIT_FSIZE, MAX_SIZE, MAX_SIZE)?;
        unshare(CloneFlags::CLONE_NEWNET)?;
        set_no_new_privs()?;
        setgroups(&[])?;
        setgid(user.gid)?;
        setuid(user.uid)?;
        work()
    }));
    if let Ok(Err(error)) = &result {
        eprintln!("{error:#}");
    }
    unsafe { _exit(i32::from(!matches!(result, Ok(Ok(()))))) }
}

fn create(path: &str) -> Result<File> {
    Ok(File::options().read(true).write(true).create_new(true).open(path)?)
}

fn pacman() -> Command {
    let mut command = Command::new("pacman");
    command.args(["--config", DOWNLOAD_CONFIG, "--dbpath", DATABASE, "--logfile", "/dev/null"]);
    command
}

pub(crate) fn run(command: &mut Command) -> Result<String> {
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
