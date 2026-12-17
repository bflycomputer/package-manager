import { closeMainWindow, showToast, Toast } from "@vicinae/api";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const statusFile = join(process.env.XDG_RUNTIME_DIR ?? `/run/user/${process.getuid?.()}`, "pond-update");

// The status file stays a single word so pond-shell keeps its existing
// behaviour. Warnings and errors are persisted next to it in `<status>.details`
// and shown with notify-send (provided by the libnotify dependency).
const script = `
shell=\${XDG_CONFIG_HOME:-$HOME/.config}/quickshell/pond-shell
[ -d "$shell" ] || shell=/etc/xdg/quickshell/pond-shell
rm -f "$1.after" "$1.details"
exec 2>>"$1.details"
echo updating > "$1"
pm -u
status=$?
if [ "$status" -ne 0 ] && [ ! -s "$1.details" ]; then
  echo "pm -u exited with status $status" >> "$1.details"
fi
case $status in 0) echo complete ;; 2) echo restart ;; *) echo failed ;; esac > "$1"
if [ -s "$1.details" ] && command -v notify-send >/dev/null 2>&1; then
  notify-send "Pond update" -- "$(cat "$1.details")" 2>/dev/null || true
fi
action=$(cat "$1.after" 2>/dev/null) && [ -n "$action" ] && python3 "$shell/settings/session.py" "$action"
`;

function updating() {
  try {
    return readFileSync(statusFile, "utf8").trim() === "updating";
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
  child.once("error", console.error);
  child.unref();
}
