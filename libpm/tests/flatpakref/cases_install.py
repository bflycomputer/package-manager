"""The plan, the answers and the protocol. Loaded by harness.py."""


@case("new: parsing")
def install_parsing():
    c = Case("parsing-install", "install refuses the same bad files before asking or requesting anything")
    before = c.snapshot()
    if os.path.exists(f"{T}/requests.log"):
        os.unlink(f"{T}/requests.log")
    for label, (text, code) in bad_files()[1].items():
        said = c.pm("install", c.file(text=text), "--sha256", hashlib.sha256(text.encode()).hexdigest()).error
        c.check(f"install, {label}: {code} (said {said})", said == code)
    c.check("no network request", not requests())
    c.check("nothing changed", c.snapshot() == before)


@case("new: protocol")
def strange_paths():
    c = Case("strange-paths", "spaces, quotes, $() and non-UTF-8 bytes in the path")
    directory = f"{c.d}/a b 'c' \"d\" $(touch PWNED) ;`touch PWNED`"
    path = c.file(path=f"{directory}/x y \udcff.flatpakref")
    c.check("inspect", c.pm("inspect", path).final.get("app_id") == APPID)
    proc = Proc(c, path)
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    proc.send("confirm")
    c.check("install", proc.finish().installed)
    c.check("nothing in the path was executed",
            not any("PWNED" in files for _, _, files in os.walk(T)) and not os.path.exists("PWNED"))


@case("new: protocol")
def plan_contents_and_success():
    c = Case("success", "the plan, progress, permissions, sidebar card, repeat install, system scope and launch")
    system = c.system_state()
    out = c.install()
    plan = out.event("plan") or {}
    c.check("installed", out.installed and out.code == 0)
    c.check("Flathub consent is a separate question naming the URL",
            (out.event("flathub_consent_required") or {}).get("url") == url("flathub"))
    c.check("plan lists the app and its runtime",
            {APP, RT} <= {o["ref"] for o in plan.get("operations", [])})
    c.check("plan shows permissions", plan.get("permissions", {}).get("Context", {}).get("shared") == "network;")
    c.check("plan says completed operations are kept", plan.get("cancel_keeps_completed_operations") is True)
    c.check("progress was reported", out.event("progress"))
    c.check("system installations untouched", c.system_state() == system)
    c.check("no privilege tool was run", not os.path.exists(f"{c.d}/privilege.log"))
    card = open(f"{c.d}/qs.log").read().splitlines() if os.path.exists(f"{c.d}/qs.log") else []
    c.check("sidebar card has a readable name while installing",
            len(card) > 1 and all(" Hello installing " in l for l in card[:-1]))
    c.check("a finished card without a launcher entry shows the app ID", card and f" {APPID} installed " in card[-1])
    again = c.pm("install", c.file(), "--sha256", hashlib.sha256(open(c.file(), "rb").read()).hexdigest())
    c.check("repeat install: already_installed", again.final.get("result") == "already_installed" and again.code == 0)
    c.check("inspect says installed", c.pm("inspect", c.file()).final.get("installed") is True)
    launched = c.pm("launch", APPID, "--branch", "stable")
    marker = f"{c.d}/home/.var/app/{APPID}/data/launched"
    for _ in range(100):
        if os.path.exists(marker):
            break
        time.sleep(0.05)
    c.check("launch starts the app", launched.final.get("result") == "launched" and os.path.exists(marker))
    c.check("launch of a missing branch fails", c.pm("launch", APPID, "--branch", "nope").error == "launch_failed")
    c.check("launch of an app not installed", c.pm("launch", "org.t.Absent").error == "not_installed")
    c.check("launch rejects an option as app ID", c.pm("launch", "--command=sh").error == "usage")
    c = Case("installed-system-wide", "the app is already installed in system scope")
    c.remote("full", "full", "right", scope="system")
    c.preinstall("full", APP, scope="system")
    before = c.snapshot()
    c.check("already_installed", c.install().final.get("result") == "already_installed")
    c.check("nothing changed", c.snapshot() == before)


@case("new: protocol")
def changed_file():
    c = Case("changed-file", "the file or the confirmation does not match what was reviewed")
    before = c.snapshot()
    path = c.file()
    reviewed = hashlib.sha256(open(path, "rb").read()).hexdigest()
    c.file(repo="full")
    c.check("file rewritten after review: file_changed", c.pm("install", path, "--sha256", reviewed).error == "file_changed")
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub", "0" * 64)
    c.check("consent for another file: file_changed", proc.finish().error == "file_changed")
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    proc.send("confirm", "0" * 64)
    c.check("confirm for another file: file_changed", proc.finish().error == "file_changed")
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("confirm")
    c.check("confirm does not imply Flathub consent", proc.finish().error == "usage")
    proc = Proc(c, c.file())
    proc.send("allow_flathub")
    proc.send("confirm")
    time.sleep(1)
    proc.until("flathub_consent_required")
    proc.p.stdin.close()
    c.check("answers sent before the question do not count", proc.finish().error == "cancelled")
    c.restored(before)


@case("new: protocol")
def cancel_timeout_busy():
    c = Case("cancel-timeout-busy", "end of input, timeout, one run at a time")
    before = c.snapshot()
    for stage in ("flathub_consent_required", "plan"):
        proc = Proc(c, c.file())
        proc.until("flathub_consent_required")
        if stage == "plan":
            proc.send("allow_flathub")
            proc.until("plan")
        proc.p.stdin.close()
        c.check(f"input closed at {stage}: cancelled", proc.finish().error == "cancelled")
    proc = Proc(c, c.file(), "--confirm-timeout", "1")
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    c.check("unanswered plan: timeout", proc.finish().error == "timeout")
    c.restored(before)
    first = Proc(c, c.file())
    first.until("flathub_consent_required")
    second = Proc(c, c.file())
    c.check("second run: busy", second.finish().error == "busy")
    first.send("allow_flathub")
    first.until("plan")
    first.send("confirm")
    first.p.stdin.close()
    c.check("input closed right after confirming: still installs", first.finish().installed)
    c = Case("reader-gone", "the reader disappears after confirming")
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    os.dup2(os.open(os.devnull, os.O_RDONLY), proc.p.stdout.fileno())
    proc.send("confirm")
    proc.p.stdin.close()
    proc.p.wait(timeout=60)
    c.check("install finishes and exits 0", proc.p.returncode == 0 and APP in commits_of(c.snapshot()))
