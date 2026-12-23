use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{bail, ensure, Context, Result};

use crate::InstallOutcome;

const NIXPKGS: &str = "nixpkgs";
const EXPERIMENTAL_FEATURES: &str = "nix-command flakes";
// libcurl 8.24.0 can hang when Nix resumes an HTTP/2 download (curl/curl#24411).
const DOWNLOAD_OPTIONS: [&str; 3] = ["--option", "http2", "false"];
const GPU: &str = include_str!("../../nix/gpu.nix");
const GPU_LINK: &str = "/var/lib/pond/gpu";

pub(crate) fn install(package: &str) -> Result<InstallOutcome> {
    let installable = format!("{NIXPKGS}#{package}");
    let output = Command::new("nix")
        .arg("--extra-experimental-features")
        .arg(EXPERIMENTAL_FEATURES)
        .args(DOWNLOAD_OPTIONS)
        .args(["profile", "add", "--impure"])
        .arg(&installable)
        .env("NIXPKGS_ALLOW_UNFREE", "1")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("starting Nix to install {installable}"))?;

    if output.status.success() {
        return Ok(InstallOutcome::Installed);
    }

    let diagnostic = String::from_utf8_lossy(&output.stderr);
    let diagnostic = diagnostic.trim();

    bail!(
        "installing {installable} with Nix failed ({}): {diagnostic}",
        output.status
    );
}

pub(crate) fn update() -> Result<()> {
    let status = Command::new("nix")
        .arg("--extra-experimental-features")
        .arg(EXPERIMENTAL_FEATURES)
        .args(DOWNLOAD_OPTIONS)
        .args(["profile", "upgrade", "--all", "--impure"])
        .env("NIXPKGS_ALLOW_UNFREE", "1")
        .stdin(Stdio::null())
        .status()
        .context("starting Nix to upgrade packages")?;
    ensure!(status.success(), "upgrading Nix packages failed ({status})");
    Ok(())
}

pub(crate) fn uninstall(package: &str) -> Result<()> {
    let listing: serde_json::Value =
        serde_json::from_slice(&profile(&["list", "--json"])?).context("parsing the Nix profile")?;
    let name = listing["elements"]
        .as_object()
        .into_iter()
        .flatten()
        .find(|(_, element)| {
            let attribute = element["attrPath"].as_str();
            attribute.and_then(|path| path.splitn(3, '.').nth(2)) == Some(package)
        })
        .map(|(name, _)| name)
        .with_context(|| format!("{package} is not in the Nix profile"))?;
    profile(&["remove", name])?;
    Ok(())
}

pub(crate) fn installed() -> Result<Vec<String>> {
    let listing: serde_json::Value =
        serde_json::from_slice(&profile(&["list", "--json"])?).context("parsing the Nix profile")?;
    Ok(listing["elements"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, element)| element["attrPath"].as_str()?.splitn(3, '.').nth(2))
        .map(str::to_owned)
        .collect())
}

fn profile(arguments: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("nix")
        .arg("--extra-experimental-features")
        .arg(EXPERIMENTAL_FEATURES)
        .arg("profile")
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .context("starting Nix")?;
    ensure!(
        output.status.success(),
        "nix profile {} failed ({}): {}",
        arguments.join(" "),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn gpu_is_current(link: &Path, name: &str) -> bool {
    link.canonicalize()
        .is_ok_and(|bundle| bundle.to_string_lossy().ends_with(&format!("-{name}")))
}

fn uses_gpu() -> Result<bool> {
    let listing: serde_json::Value =
        serde_json::from_slice(&profile(&["list", "--json"])?).context("parsing the Nix profile")?;
    let packages = listing["elements"]
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(_, element)| element["storePaths"].as_array().into_iter().flatten())
        .filter_map(|path| path.as_str());
    let output = Command::new("nix-store")
        .args(["--query", "--requisites"])
        .args(packages)
        .stdin(Stdio::null())
        .output()
        .context("starting Nix")?;
    ensure!(
        output.status.success(),
        "listing Nix dependencies failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let dependencies = String::from_utf8_lossy(&output.stdout);
    // Nix apps that use OpenGL or Vulkan depend on one of these.
    Ok(dependencies.contains("-libglvnd-") || dependencies.contains("-vulkan-loader-"))
}

pub(crate) fn update_gpu() -> Result<()> {
    let library = fs::read_link("/usr/lib/libnvidia-ml.so.1").ok();
    let version = library
        .as_deref()
        .map(|library| {
            library
                .to_str()
                .and_then(|name| name.strip_prefix("libnvidia-ml.so."))
                .context("reading the NVIDIA driver version")
        })
        .transpose()?;
    let name = format!("pond-nix-gpu-{}", version.unwrap_or("mesa"));
    if gpu_is_current(Path::new(GPU_LINK), &name) || !uses_gpu()? {
        return Ok(());
    }

    let mut build = Command::new("pkexec");
    build
        .args(["pm-root", "nix"])
        .arg("--extra-experimental-features")
        .arg(EXPERIMENTAL_FEATURES)
        .args(DOWNLOAD_OPTIONS)
        .args(["build", "--impure", "--expr", GPU, "--out-link", GPU_LINK])
        .args(["--argstr", "name", &name])
        .stdin(Stdio::null());
    if let Some(version) = version {
        build.args(["--argstr", "version", version]);
    }
    let status = build
        .status()
        .context("starting Nix to build GPU drivers")?;
    ensure!(
        status.success(),
        "building Nix GPU drivers failed ({status})"
    );
    Ok(())
}
