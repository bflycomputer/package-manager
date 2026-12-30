//! Offline parsing of a downloaded `.flatpakref`. The file never reaches libflatpak.
use std::{fs, io::Read, path::Path, process::Command};

use anyhow::Context;

use libflatpak::glib;

use super::Failure;

const LIMIT: u64 = 64 * 1024;

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct RefFile {
    pub app_id: String,
    pub branch: String,
    pub url: String,
    pub key: Vec<u8>,
}

/// The file's bytes. Anything but a small regular file is refused.
pub(crate) fn read(path: &Path) -> Result<Vec<u8>, Failure> {
    let unreadable =
        |e: std::io::Error| Failure::new("file_unreadable", format!("cannot read the file: {e}"));
    // Checked before opening, so that a FIFO cannot block.
    if !fs::metadata(path).map_err(unreadable)?.is_file() {
        return Err(Failure::new("file_unreadable", "not a regular file"));
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut data))
        .map_err(unreadable)?;
    if data.len() as u64 > LIMIT {
        return Err(Failure::new(
            "file_too_large",
            "the file is larger than 64 KiB",
        ));
    }
    Ok(data)
}

pub(crate) fn parse(data: &[u8]) -> Result<RefFile, Failure> {
    let malformed = |message: &str| Failure::new("malformed", message);
    let text = std::str::from_utf8(data).map_err(|_| malformed("the file is not UTF-8"))?;
    let mut in_group = false;
    let mut keys = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if line != "[Flatpak Ref]" || in_group {
                return Err(malformed("expected a single [Flatpak Ref] group"));
            }
            in_group = true;
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| malformed("a line is not key=value"))?;
        if !in_group {
            return Err(malformed("a key comes before [Flatpak Ref]"));
        }
        if keys.insert(key.trim_end(), value.trim_start()).is_some() {
            return Err(Failure::new(
                "duplicate_key",
                format!("duplicate key {}", key.trim_end()),
            ));
        }
    }
    if !in_group {
        return Err(malformed("no [Flatpak Ref] group"));
    }

    if !matches!(keys.get("Version").copied(), None | Some("1")) {
        return Err(Failure::new(
            "unsupported_version",
            "this version of the file format is not supported",
        ));
    }
    match keys.get("IsRuntime").copied() {
        None | Some("false") => {}
        Some("true") => {
            return Err(Failure::new(
                "runtime_unsupported",
                "runtimes cannot be installed this way",
            ))
        }
        Some(_) => return Err(malformed("IsRuntime is neither true nor false")),
    }
    let app_id = *keys.get("Name").ok_or_else(|| malformed("no Name"))?;
    if !is_app_id(app_id) {
        return Err(malformed("Name is not an app ID"));
    }
    let branch = keys.get("Branch").copied().unwrap_or("master");
    if !is_branch(branch) {
        return Err(malformed("Branch is not valid"));
    }
    let url = *keys.get("Url").ok_or_else(|| malformed("no Url"))?;
    check_url(url)?;
    let encoded = keys
        .get("GPGKey")
        .copied()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Failure::new("unsigned", "the file has no GPGKey"))?;
    let base64 = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=');
    if !encoded.chars().all(base64) || encoded.len() % 4 != 0 {
        return Err(Failure::new("bad_key", "GPGKey is not base64"));
    }
    Ok(RefFile {
        app_id: app_id.to_owned(),
        branch: branch.to_owned(),
        url: url.to_owned(),
        key: glib::base64_decode(encoded),
    })
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

/// At least three dot-separated elements, none empty or starting with a digit.
pub(crate) fn is_app_id(name: &str) -> bool {
    name.len() <= 255
        && name.split('.').count() >= 3
        && name.split('.').all(|part| {
            part.chars().all(word)
                && part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        })
}

pub(crate) fn is_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 255
        && !branch.starts_with(['.', '-'])
        && branch.chars().all(|c| word(c) || c == '.')
}

fn check_url(url: &str) -> Result<(), Failure> {
    let insecure = |message| Failure::new("insecure_url", message);
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| insecure("Url is not an HTTPS URL"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err(insecure("Url has no host or contains user information"));
    }
    if !url.chars().all(|c| c.is_ascii_graphic() && c != '\\') {
        return Err(insecure("Url contains spaces or unusual characters"));
    }
    Ok(())
}

/// Primary key fingerprints in a keyring file. Nothing is imported into the user's keyring.
pub(crate) fn fingerprints(keyring: &Path) -> anyhow::Result<Vec<String>> {
    let home = tempfile::tempdir().context("creating a temporary GnuPG home")?;
    let out = Command::new("gpg")
        .arg("--homedir")
        .arg(home.path())
        .args([
            "--no-options",
            "--batch",
            "--show-keys",
            "--with-colons",
            "--",
        ])
        .arg(keyring)
        .output()
        .context("starting gpg")?;
    let mut primary = false;
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let fields: Vec<&str> = line.split(':').collect();
        match fields[0] {
            "pub" => primary = true,
            "fpr" if primary => {
                found.extend(fields.get(9).map(|f| (*f).to_owned()));
                primary = false;
            }
            _ => {}
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "[Flatpak Ref]\nName=org.example.App\nBranch=stable\n\
                        Url=https://example.org/repo/\nGPGKey=aGVsbG8=\n";

    fn code(text: &str) -> &'static str {
        parse(text.as_bytes()).unwrap_err().code
    }

    #[test]
    fn parses_a_valid_file_and_ignores_extra_keys() {
        let text = format!("{GOOD}Title=x\nRuntimeRepo=http://evil\nSuggestRemoteName=flathub\n");
        let file = parse(text.as_bytes()).unwrap();
        assert_eq!(file.app_id, "org.example.App");
        assert_eq!(file.branch, "stable");
        assert_eq!(file.key, b"hello");
    }

    #[test]
    fn rejects_bad_files_with_a_specific_code() {
        assert_eq!(code("nonsense"), "malformed");
        assert_eq!(code(""), "malformed");
        assert_eq!(code(&format!("{GOOD}[Other]\n")), "malformed");
        assert_eq!(
            code(&format!("{GOOD}Url=https://other.example/\n")),
            "duplicate_key"
        );
        assert_eq!(code(&GOOD.replace("GPGKey=aGVsbG8=\n", "")), "unsigned");
        assert_eq!(code(&GOOD.replace("aGVsbG8=", "!!!!")), "bad_key");
        assert_eq!(
            code(&format!("{GOOD}IsRuntime=true\n")),
            "runtime_unsupported"
        );
        assert_eq!(code(&GOOD.replace("https://", "http://")), "insecure_url");
        assert_eq!(
            code(&GOOD.replace("https://", "https://user:pw@")),
            "insecure_url"
        );
        assert_eq!(
            code(&GOOD.replace("org.example.App", "../../x.y.z")),
            "malformed"
        );
        assert_eq!(
            code(&GOOD.replace("org.example.App", "org.App")),
            "malformed"
        );
        assert_eq!(
            code(&GOOD.replace("Branch=stable", "Branch=a/b")),
            "malformed"
        );
    }
}
