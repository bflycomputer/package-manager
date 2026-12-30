#!/bin/sh
# Builds `pm`, then runs the .flatpakref tests in a disposable sandbox: host read-only, empty /run
# and /home, no buses, loopback only. Flatpak never runs outside it. Exit status 0 means all passed.
# Arguments name the case functions to run; default is all.
# Optional: POND_PM_FLATHUB_DATA=<dir> with real Flathub data (sub.gz, commits.txt, commits,
# flathub.gpg) adds the checks against the whole index and real signed commits.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
work=${CARGO_TARGET_DIR:-$repo/target}
mkdir -p "$work/flatpakref-tests"
work=$(cd "$work/flatpakref-tests" && pwd)
cd "$repo"

# The build with the test seam has its own target directory so it cannot be mistaken for `pm`.
CARGO_TARGET_DIR="$work/seam" cargo build --locked --quiet -p pm --features libpm/flatpakref-test-seam
unit=$(CARGO_TARGET_DIR="$work/seam" cargo test --locked --quiet -p libpm --lib --no-run \
  --features flatpakref-test-seam --message-format=json |
  python3 -c 'import json,sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m["target"]["name"] == "libpm" and m.get("executable"):
        print(m["executable"])')
CARGO_TARGET_DIR="$work/release" cargo build --locked --quiet --release -p pm
if CARGO_TARGET_DIR="$work/release" cargo build --locked --quiet --release -p pm \
  --features libpm/flatpakref-test-seam 2>"$work/seam-release.log"; then
  seam_release=built
elif grep -q 'must never be part of a release build' "$work/seam-release.log"; then
  seam_release=refused
else
  seam_release=failed-otherwise
fi

# Something a flatpak can run without a real runtime.
printf '%s\n' 'fn main() {
    let data = std::env::var("XDG_DATA_HOME").unwrap();
    std::fs::write(format!("{data}/launched"), "yes").unwrap();
}' >"$work/hello.rs"
rustc -O -C target-feature=+crt-static -o "$work/hello" "$work/hello.rs"
# An apply_extra script, which runs without a runtime: it records the files it was given.
printf '%s\n' 'fn main() {
    let mut names: Vec<_> = std::fs::read_dir("/app/extra").unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    let all: Vec<u8> = names.iter().flat_map(|p| std::fs::read(p).unwrap()).collect();
    std::fs::write("/app/extra/applied", all).unwrap();
}' >"$work/apply_extra.rs"
rustc -O -C target-feature=+crt-static -o "$work/apply_extra" "$work/apply_extra.rs"

# Throwaway certificate authority, trusted only inside the sandbox.
tls=$work/tls
rm -rf "$tls"
mkdir -p "$tls"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=pond test CA" \
  -addext basicConstraints=critical,CA:TRUE -keyout "$tls/ca.key" -out "$tls/ca.pem" 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj /CN=repo.test -keyout "$tls/server.key" -out "$tls/server.csr" 2>/dev/null
printf 'subjectAltName=DNS:repo.test,DNS:dl.flathub.org\nextendedKeyUsage=serverAuth\n' >"$tls/ext"
openssl x509 -req -in "$tls/server.csr" -CA "$tls/ca.pem" -CAkey "$tls/ca.key" -CAcreateserial \
  -days 2 -extfile "$tls/ext" -out "$tls/server.pem" 2>/dev/null

# The distribution's own Flathub definition, read by the tests; absent on some hosts.
shipped=/usr/share/flatpak/remotes.d
[ -d "$shipped" ] || shipped=
data=${POND_PM_FLATHUB_DATA:-}
[ -z "$data" ] || data=$(cd "$data" && pwd)
config=/var/lib/flatpak/repo/config
host_state() { [ -r "$config" ] && sha256sum "$config" || echo absent; }
before=$(host_state)
status=0
bwrap --ro-bind / / --dev /dev --proc /proc \
  --tmpfs /run --tmpfs /tmp --tmpfs /var/tmp --tmpfs /usr/share/flatpak/remotes.d --tmpfs /home \
  ${shipped:+--ro-bind "$shipped" /tmp/shipped-remotes.d} \
  --ro-bind "$repo" "$repo" --ro-bind "$work" "$work" ${data:+--ro-bind "$data" "$data"} \
  --ro-bind "$tls/ca.pem" "$(readlink -f /etc/ssl/certs/ca-certificates.crt)" \
  --unshare-net --unshare-pid --unshare-ipc --die-with-parent \
  --clearenv --setenv PATH /usr/bin --setenv LANG C.UTF-8 \
  --setenv PM "$work/seam/debug/pm" --setenv PM_RELEASE "$work/release/release/pm" \
  --setenv UNIT "$unit" --setenv HELLO "$work/hello" --setenv APPLY_EXTRA "$work/apply_extra" --setenv TLS "$tls" \
  --setenv SEAM_RELEASE "$seam_release" --setenv FLATHUB_DATA "$data" \
  --setenv SHIPPED_REMOTES "${shipped:+/tmp/shipped-remotes.d}" \
  python3 -B "$here/harness.py" "$@" || status=$?
after=$(host_state)
printf '\nhost %s before: %s\nhost %s after:  %s\nexit status: %s\n' \
  "$config" "${before%% *}" "$config" "${after%% *}" "$status"
[ "$before" = "$after" ] || { echo "REAL SYSTEM FLATPAK CONFIG CHANGED" >&2; exit 3; }
exit "$status"
