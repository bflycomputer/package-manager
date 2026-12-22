use std::{
    collections::HashMap,
    fs::{self, File},
    os::unix::fs::symlink,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{ensure, Context, Result};

const DELTAS: &str = "https://repo.butterfly.so/deltas";
const CACHE: &str = "/var/cache/pacman/pkg";
const DATABASE: &str = "/var/cache/pond-pm/db";
const PACKAGES: &str = "/var/cache/pond-pm/pkg";
const WORK: &str = "/var/cache/pond-pm/work";
const MAX_SIZE: u64 = 1 << 30;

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
    let installed = run(pacman().arg("-Q"))?;
    let installed: HashMap<&str, &str> =
        installed.lines().filter_map(|line| line.split_once(' ')).collect();

    let mut remaining = Vec::new();
    for line in pending.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let [repository, name, version, file, location] = fields[..] else {
            continue;
        };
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
        let package = format!("{CACHE}/{old}");
        if !Path::new(&package).exists() {
            return Ok(false);
        }

        let _ = fs::remove_dir_all(WORK);
        fs::create_dir(WORK).context("creating the work directory")?;
        let [delta, base, new, signature] =
            ["delta", "old.tar", "new.tar", "new.tar.sig"].map(|name| format!("{WORK}/{name}"));
        let source = format!("{DELTAS}/{}/{}", self.repository, self.file);
        let downloaded = Command::new("curl")
            .args(["-sfL", "--fail-early", "--connect-timeout", "20"])
            .args(["--speed-limit", "1024", "--speed-time", "60"])
            .args(["--max-filesize", &MAX_SIZE.to_string()])
            .args(["-o", &delta, &format!("{source}/{old}.delta")])
            .args(["-o", &signature])
            .arg(format!("{source}/{}.sig", self.file.trim_end_matches(".zst")))
            .stdin(Stdio::null())
            .status()
            .context("starting curl")?;
        if !downloaded.success() {
            return Ok(false);
        }

        unpack(&[&package], &base)?;
        unpack(&["--long=31", "--mmap-dict", &format!("--patch-from={base}"), &delta], &new)?;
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

fn unpack(arguments: &[&str], destination: &str) -> Result<()> {
    run(Command::new("prlimit")
        .arg(format!("--fsize={MAX_SIZE}"))
        .args(["unshare", "--net", "setpriv", "--reuid=alpm", "--regid=alpm"])
        .args(["--clear-groups", "--no-new-privs", "--inh-caps=-all", "zstd", "-dqc"])
        .args(arguments)
        .stdout(File::create(destination)?))?;
    Ok(())
}

fn pacman() -> Command {
    let mut command = Command::new("pacman");
    command.args(["--dbpath", DATABASE, "--logfile", "/dev/null"]);
    command
}

fn run(command: &mut Command) -> Result<String> {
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
