//! The fail-closed walk over an app's dependencies.
use std::collections::HashSet;

use anyhow::{bail, Context, Result};
use libflatpak::{gio, glib, prelude::*};

use super::{
    extra_data,
    installations::{children, installations, label, root, triples},
    trust::{keyfile, trusted_installed, Source},
};

const NC: Option<&gio::Cancellable> = None;

/// An extension point declared in metadata.
#[derive(Debug)]
struct Point {
    name: String,
    subdirectories: bool,
    branches: Vec<String>,
}

impl Point {
    fn matches(&self, name: &str, branch: &str) -> bool {
        (name == self.name || (self.subdirectories && name.starts_with(&format!("{}.", self.name))))
            && self.branches.iter().any(|b| b == branch)
    }
}

/// Conditions never narrow the walk: every installed match is checked.
fn known_condition(c: &str) -> bool {
    matches!(c, "active-gl-driver" | "active-gtk-theme" | "have-intel-gpu")
        || c.starts_with("have-kernel-module-")
        || c.starts_with("on-xdg-desktop-")
        // Appears in real KDE 5.10 metadata.
        || c == "on-gnome-platform"
}

const EXTENSION_KEYS: &[&str] = &[
    "directory",
    "autodelete",
    "no-autodownload",
    "locale-subset",
    "version",
    "versions",
    "subdirectories",
    "subdirectory-suffix",
    "add-ld-path",
    "merge-dirs",
    "download-if",
    "enable-if",
    "autoprune-unless",
    // Appear in real KDE 6.11 and 6.12 metadata. Neither changes which refs a point matches.
    "bundle",
    "//TODO",
];

/// Runtimes an extension's `apply_extra` script may run on. Flatpak plans `[ExtensionOf] runtime`
/// under this condition, but prefers `[Runtime] runtime` when it runs the script, so both count.
fn apply_extra_runtimes(full: &str, meta: &glib::KeyFile) -> Vec<String> {
    if !full.starts_with("runtime/")
        || !meta.has_group("Extra Data")
        || meta.boolean("Extra Data", "NoRuntime").unwrap_or(false)
    {
        return Vec::new();
    }
    ["Runtime", "ExtensionOf"]
        .iter()
        .filter_map(|group| meta.string(group, "runtime").ok())
        .map(|runtime| format!("runtime/{runtime}"))
        .collect()
}

/// Extension points declared by `meta`. Anything not understood is an error, so the caller refuses.
fn recognize(meta: &glib::KeyFile, branch: &str) -> Result<Vec<Point>> {
    let mut points = Vec::new();
    for group in meta.groups().iter() {
        let group = group.as_str();
        let (allowed, extension): (&[&str], Option<&str>) = match group {
            "Application" => (
                &[
                    "name",
                    "runtime",
                    "sdk",
                    "command",
                    "base",
                    "tags",
                    "required-flatpak",
                ],
                None,
            ),
            "Runtime" => (
                &[
                    "name",
                    "runtime",
                    "sdk",
                    "tags",
                    "command",
                    "required-flatpak",
                ],
                None,
            ),
            "ExtensionOf" => (&["ref", "runtime", "priority", "tag"], None),
            "Context" => (
                &[
                    "shared",
                    "sockets",
                    "devices",
                    "features",
                    "filesystems",
                    "persistent",
                    "unset-environment",
                ],
                None,
            ),
            "Extra Data" => {
                extra_data::declared(meta)?;
                continue;
            }
            "Build" => (&["built-extensions"], None),
            "USB Devices" => (&["enumerable-devices", "hidden-devices"], None),
            "X-DConf" => (&["paths", "migrate-path"], None),
            // Keys here are names chosen by the app: variables, bus names, subsystem policies.
            "Environment" | "Session Bus Policy" | "System Bus Policy" => continue,
            g if g.starts_with("Policy ") => continue,
            g => match g.strip_prefix("Extension ") {
                Some(name) => (EXTENSION_KEYS, name.split('@').next()),
                None => bail!("unknown group [{g}]"),
            },
        };
        for key in meta.keys(group)?.iter() {
            if !allowed.contains(&key.as_str()) {
                bail!("unknown key {} in [{group}]", key.as_str());
            }
        }
        let Some(name) = extension else { continue };
        if name.is_empty() {
            bail!("extension point without a name");
        }
        let list = |key: &str| -> Vec<String> {
            meta.string(group, key)
                .map(|v| {
                    v.split(';')
                        .filter(|x| !x.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        for key in ["download-if", "enable-if", "autoprune-unless"] {
            if let Some(condition) = list(key).iter().find(|c| !known_condition(c)) {
                bail!("unknown condition {condition} in [{group}]");
            }
        }
        let mut branches = list("versions");
        branches.extend(list("version"));
        if branches.is_empty() {
            branches.push(branch.to_owned());
        }
        let subdirectories = meta.boolean(group, "subdirectories").unwrap_or(false);
        points.push(Point {
            name: name.to_owned(),
            subdirectories,
            branches,
        });
    }
    Ok(points)
}

/// A ref the transaction is about to install or update, with its new metadata.
pub(crate) struct Planned {
    pub full: String,
    pub metadata: Option<Vec<u8>>,
}

/// Walks the runtime, each extension point of the app, the runtime and every matched extension,
/// across all installations. Returns the reasons to refuse; an error also means refuse.
/// `planned` is None before the transaction, when only installed refs can be judged.
pub(crate) fn account(
    app: &str,
    app_metadata: &glib::KeyFile,
    planned: Option<&[Planned]>,
    trust: &[Source],
) -> Result<Vec<String>> {
    let mut refused = Vec::new();
    let mut installed = Vec::new();
    let mut unmaintained = Vec::new();
    for inst in installations()? {
        inst.drop_caches(NC).ok();
        let base = root(&inst)?;
        // A broken installation can list nothing while its deployed directories still get mounted.
        // Before first use an installation has no repository, only the exports/ directory.
        let only_exports = children(&base)?.iter().all(|path| {
            path.ends_with("exports") && path.symlink_metadata().is_ok_and(|m| m.is_dir())
        });
        if !only_exports {
            glib::KeyFile::new()
                .load_from_file(base.join("repo/config"), glib::KeyFileFlags::NONE)
                .with_context(|| {
                    format!(
                        "cannot read the repository of installation {}",
                        label(&inst)
                    )
                })?;
        }
        let mut listed = HashSet::new();
        for r in inst
            .list_installed_refs(NC)
            .with_context(|| format!("cannot list installation {}", label(&inst)))?
        {
            let full = r.format_ref().context("unformattable ref")?.to_string();
            listed.insert(full.clone());
            installed.push((inst.clone(), full, r));
        }
        for (name, arch, branch, path) in triples(&base.join("runtime"))? {
            let full = format!("runtime/{name}/{arch}/{branch}");
            if path.join("active").symlink_metadata().is_ok() && !listed.contains(&full) {
                refused.push(format!(
                    "{full} is deployed in {} but not listed as installed",
                    label(&inst)
                ));
            }
        }
        for (name, _, branch, _) in triples(&base.join("extension"))? {
            unmaintained.push((label(&inst), name, branch));
        }
    }
    let replaced = |full: &str| planned.is_some_and(|p| p.iter().any(|x| x.full == full));
    let runtime = format!(
        "runtime/{}",
        app_metadata
            .string("Application", "runtime")
            .context("app names no runtime")?
    );
    if planned.is_some() && !replaced(&runtime) && !installed.iter().any(|(_, f, _)| *f == runtime)
    {
        refused.push(format!("the source of {runtime} cannot be identified"));
    }

    let mut queue = Vec::new();
    let mut seen = HashSet::from([app.to_owned()]);
    let mut wanted = vec![runtime.clone()];
    let mut next = Some((app.to_owned(), app_metadata.clone()));
    while let Some((full, metadata)) = next {
        let branch = full.rsplit('/').next().unwrap_or_default();
        // One that is neither installed nor planned cannot be used to run the script.
        wanted.extend(apply_extra_runtimes(&full, &metadata));
        match recognize(&metadata, branch) {
            Err(e) => refused.push(format!(
                "{full} has metadata this installer does not understand: {e}"
            )),
            Ok(points) => {
                let candidates = installed
                    .iter()
                    .map(|x| &x.1)
                    .chain(planned.unwrap_or_default().iter().map(|p| &p.full));
                for other in candidates {
                    let part: Vec<&str> = other.split('/').collect();
                    if part[0] == "runtime" && points.iter().any(|p| p.matches(part[1], part[3])) {
                        wanted.push(other.clone());
                    }
                }
                for (scope, name, branch) in &unmaintained {
                    if points.iter().any(|p| p.matches(name, branch)) {
                        refused.push(format!(
                            "unmaintained extension {name} {branch} in {scope} has no remote or signature"
                        ));
                    }
                }
            }
        }
        for full in std::mem::take(&mut wanted) {
            if !seen.insert(full.clone()) {
                continue;
            }
            for (inst, _, r) in installed.iter().filter(|x| x.1 == full) {
                // The transaction replaces user refs, so their old content does not matter.
                if inst.is_user() && replaced(&full) {
                    continue;
                }
                let origin = r.origin().unwrap_or_default();
                if let Err(e) = trusted_installed(inst, r, trust) {
                    refused.push(format!(
                        "{full} in {} from remote {origin}: {e:#}",
                        label(inst)
                    ));
                }
                match r
                    .load_metadata(NC)
                    .map_err(anyhow::Error::from)
                    .and_then(|b| keyfile(&b))
                {
                    Ok(metadata) => queue.push((full.clone(), metadata)),
                    Err(_) => refused.push(format!(
                        "cannot read the metadata of {full} in {}",
                        label(inst)
                    )),
                }
            }
            for p in planned
                .unwrap_or_default()
                .iter()
                .filter(|p| p.full == full)
            {
                match p.metadata.as_deref().map(keyfile) {
                    Some(Ok(metadata)) => queue.push((full.clone(), metadata)),
                    _ => refused.push(format!("no metadata for {full}")),
                }
            }
        }
        next = queue.pop();
    }
    for p in planned.unwrap_or_default() {
        if !seen.contains(&p.full) {
            refused.push(format!(
                "{} is planned but no dependency rule accounts for it",
                p.full
            ));
        }
    }
    refused.sort();
    refused.dedup();
    Ok(refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use libflatpak::Installation;
    use std::fs;

    fn variable(name: &str) -> String {
        std::env::var("POND_PM_SANDBOX").expect("run only by tests/flatpakref, inside its sandbox");
        std::env::var(name).expect(name)
    }

    fn points(extension: &str) -> Result<Vec<Point>> {
        let text = format!("[Extension org.t.App.Plugin]\ndirectory=p\nversion=1\nsubdirectories=true\n{extension}");
        recognize(&keyfile(text.as_bytes()).unwrap(), "stable")
    }

    #[test]
    fn kde_exceptions_still_yield_the_point_and_match_extensions() {
        for extra in [
            "bundle=true\n",
            "//TODO=words\n",
            "download-if=on-gnome-platform\n",
        ] {
            let points = points(extra).unwrap();
            assert_eq!(points.len(), 1, "{extra}");
            assert!(points[0].matches("org.t.App.Plugin.Rogue", "1"), "{extra}");
        }
    }

    #[test]
    fn unknown_metadata_is_an_error() {
        for extra in [
            "future=1\n",
            "download-if=future\n",
            "enable-if=on-gnome-platform2\n",
            "[Future]\nx=1\n",
        ] {
            assert!(points(extra).is_err(), "{extra}");
        }
    }

    /// Run by tests/flatpakref against metadata from the real Flathub index.
    #[test]
    #[ignore]
    fn recognizes_every_file_in_directory() {
        let dir = std::env::var("POND_PM_METADATA_DIR").expect("POND_PM_METADATA_DIR");
        let odd: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.unwrap().path();
                let meta = keyfile(&fs::read(&path).unwrap()).map_err(|e| e.to_string());
                let result = meta.and_then(|m| recognize(&m, "stable").map_err(|e| e.to_string()));
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                result.err().map(|e| format!("UNRECOGNIZED {name} {e}"))
            })
            .collect();
        println!("{}", odd.join("\n"));
    }

    #[test]
    #[ignore]
    fn accounts_for_an_installed_app_from_environment() {
        let app = variable("POND_PM_APP_REF");
        let trusted = [Source {
            url: variable("POND_PM_SOURCE_URL"),
            fingerprint: variable("POND_PM_SOURCE_FPR"),
        }];
        let installed = Installation::new_user(NC)
            .unwrap()
            .list_installed_refs(NC)
            .unwrap()
            .into_iter()
            .find(|r| r.format_ref().is_some_and(|f| f == app.as_str()))
            .expect("the app is installed");
        let metadata = keyfile(&installed.load_metadata(NC).unwrap()).unwrap();
        for reason in account(&app, &metadata, None, &trusted).unwrap() {
            println!("\nREFUSE {reason}");
        }
        println!("\nACCOUNTED");
    }
}
