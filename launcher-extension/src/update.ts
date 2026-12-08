import { closeMainWindow, showToast, Toast } from "@vicinae/api";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const statusFile = join(process.env.XDG_RUNTIME_DIR ?? `/run/user/${process.getuid?.()}`, "pond-update");

const script = `
shell=\${XDG_CONFIG_HOME:-$HOME/.config}/quickshell/pond-shell
[ -d "$shell" ] || shell=/etc/xdg/quickshell/pond-shell
rm -f "$1.after"
echo updating > "$1"
pm -u
case $? in 0) echo complete ;; 2) echo restart ;; *) echo failed ;; esac > "$1"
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
  const child = spawn("sh", ["-c", script, "sh", statusFile], { detached: true, stdio: "ignore" });
  child.once("error", console.error);
  child.unref();
}
