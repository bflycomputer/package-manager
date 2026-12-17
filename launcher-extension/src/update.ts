import { closeMainWindow, showToast, Toast } from "@vicinae/api";
import { spawn, spawnSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";

const statusFile = join(process.env.XDG_RUNTIME_DIR ?? `/run/user/${process.getuid?.()}`, "pond-update");
const lockFile = `${statusFile}.lock`;

// The status file stays a single word so pond-shell keeps its existing
// behaviour. An OS-level flock prevents concurrent updates and stale locks,
// while the EXIT/signal trap guarantees `updating` never sticks on crash.
const script = `
status_file="$1"
exec 9>"$status_file.lock"
if ! flock -n 9; then
  exit 0
fi
completed=0
cleanup() {
  if [ "$completed" -ne 1 ]; then
    [ -s "$status_file.details" ] || echo "Pond update terminated unexpectedly" >> "$status_file.details"
    echo failed > "$status_file"
    if command -v notify-send >/dev/null 2>&1; then
      notify-send "Pond update" -- "$(cat "$status_file.details")" 2>/dev/null || true
    fi
  fi
}
trap cleanup EXIT HUP INT TERM

shell=\${XDG_CONFIG_HOME:-$HOME/.config}/quickshell/pond-shell
[ -d "$shell" ] || shell=/etc/xdg/quickshell/pond-shell
rm -f "$status_file.after" "$status_file.details"
exec 2>>"$status_file.details"
echo updating > "$status_file"
pm -u
status=$?
if [ "$status" -ne 0 ] && [ ! -s "$status_file.details" ]; then
  echo "pm -u exited with status $status" >> "$status_file.details"
fi
case $status in 0) echo complete ;; 2) echo restart ;; *) echo failed ;; esac > "$status_file"
completed=1
if [ -s "$status_file.details" ] && command -v notify-send >/dev/null 2>&1; then
  notify-send "Pond update" -- "$(cat "$status_file.details")" 2>/dev/null || true
fi
action=$(cat "$status_file.after" 2>/dev/null) && [ -n "$action" ] && python3 "$shell/settings/session.py" "$action"
`;

function updating() {
  try {
    const probe = spawnSync("flock", ["-n", lockFile, "true"], { stdio: "ignore" });
    return probe.status !== 0 && probe.error == null;
  } catch {
    return false;
  }
}

export default async function UpdatePond() {
  if (updating()) {
    await showToast({ style: Toast.Style.Failure, title: "Pond is already updating" });
    return;
  }
  await closeMainWindow();
  // The script redirects its own stderr to the details file, so warnings from
  // pm -u are persisted even though the detached process ignores stdio.
  const child = spawn("sh", ["-c", script, "sh", statusFile], { detached: true, stdio: "ignore" });
  child.once("error", (err: Error) => {
    console.error(err);
    try {
      writeFileSync(`${statusFile}.details`, `Failed to start updater: ${err.message}\n`);
      writeFileSync(statusFile, "failed\n");
    } catch {
      // Ignore secondary write failures when reporting spawn errors.
    }
  });
  child.unref();
}
