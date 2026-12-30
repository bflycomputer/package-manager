"""What an unfinished run leaves installed, and says about it. Loaded by harness.py."""


@case("review: 2 stale journal")
def stale_journal():
    for label, repo, key in (("newer-commit", "flathub", "flat"), ("other-origin", "full", "right")):
        c = Case(f"stale-journal-{label}", f"after a killed run someone else installs the runtime ({label})")
        out = c.install(on_middownload=lambda p: p.kill())
        c.check("killed after the runtime was installed", out.code == -9 and f"installed {RT}" in c.snapshot())
        c.fp("uninstall", "-y", "--noninteractive", "--force-remove", RT)
        if label == "newer-commit":
            publish(f"{T}/www/flathub", RT, rt_meta(), "flat")
            summary(f"{T}/www/flathub", "flat")
        else:
            c.remote("theirs", repo, key)
        c.preinstall("flathub" if label == "newer-commit" else "theirs", RT, alone=True)
        theirs = c.snapshot()[f"installed {RT}"]
        refs, _, _ = reported(next_run(c))
        c.check("the next run leaves their runtime installed", c.snapshot().get(f"installed {RT}") == theirs)
        c.check("and does not list it as a leftover", refs and RT not in refs)


@case("review 2: plain cancel")
def plain_cancel():
    c = Case("plain-cancel", "cancel mid-download, after runtimes are installed")
    out = c.install(act="cancel")
    c.check("cancelled, with no cleanup failure", out.final.get("message") == "cancelled; anything already installed or updated remains")
    c.check("no journal remains", not os.path.exists(journal_file(c)))
    c.remote("flathub", "flathub", "flat")
    c.preinstall("flathub", RT, alone=True)
    proc = Proc(c, c.file())
    proc.p.stdin.close()
    proc.finish()
    c.check("a runtime installed afterwards survives the next run", f"installed {RT}" in c.snapshot())


@case("review 2: corrupt journal")
def corrupt_journal():
    c = Case("corrupt-journal", "a journal that is not UTF-8")
    os.makedirs(os.path.dirname(journal_file(c)), exist_ok=True)
    open(journal_file(c), "wb").write(b"app \xff\xfe\n")
    out = c.install()
    c.check("reported once", out.error == "cleanup_failed" and "set aside" in out.final.get("message", ""))
    c.check("the next install works", c.install().installed)


@case("review 3: ownership must be proved")
def crash_then_reinstall():
    c = Case("crash-then-reinstall", "killed run; the user reinstalls the same runtime commit from the same origin")
    c.install(on_middownload=lambda p: p.kill())
    before = c.snapshot()
    c.fp("uninstall", "-y", "--noninteractive", "--force-remove", RT)
    c.preinstall("flathub", RT, alone=True)
    c.check("same commit, same origin", c.snapshot().get(f"installed {RT}") == before.get(f"installed {RT}"))
    installed = {k for k in c.snapshot() if k.startswith("installed ")}
    out = next_run(c)
    refs, remotes, message = reported(out)
    c.check("their runtime survives", f"installed {RT}" in c.snapshot())
    c.check("no ref is uninstalled", installed <= set(c.snapshot()))
    c.check("every leftover ref is reported", refs and {f"installed {r}" for r in refs} == installed)
    c.check("the message gives the command", f"flatpak uninstall --user --no-related {' '.join(refs)}" in message)
    c.check("the remotes they use stay and are reported",
            "flathub" in remotes and all(f'config [remote "{r}"]' in c.snapshot() for r in remotes))
    c.check("no journal remains", not os.path.exists(journal_file(c)))
    if refs:
        c.fp("uninstall", "-y", "--noninteractive", "--no-related", *refs)
    c.check("the reported refs can be uninstalled by hand", not any(k.startswith("installed ") for k in c.snapshot()))
    c.check("reported once", not next_run(c).event("leftovers"))


@case("review 3: ownership must be proved")
def installed_by_someone_else_during_the_run():
    c = Case("raced-install", "another process installs a planned runtime before this run's operation reaches it")
    before = c.snapshot()
    open(f"{T}/slow", "w").close()
    if os.path.exists(f"{T}/middownload"):
        os.unlink(f"{T}/middownload")
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    c.preinstall("flathub", RT, alone=True)
    proc.send("confirm")
    for _ in range(600):
        if os.path.exists(f"{T}/middownload"):
            break
        time.sleep(0.05)
    proc.send("cancel")
    time.sleep(0.5)
    os.unlink(f"{T}/slow")
    out = proc.finish()
    c.show(out)
    refs, remotes, _ = reported(out)
    c.check("cancelled", out.error == "cancelled")
    c.check("their runtime survives", f"installed {RT}" in c.snapshot())
    c.check("it is reported, with its remote", RT in refs and "flathub" in remotes)
    kept_and_reported(c, before, out, newly_installed(c, before) | {RT}, their_pin=RT)


@case("review 3: ownership must be proved")
def locale_installed_before_the_run():
    c = Case("earlier-locale", "a .Locale that was there before; its runtime is installed by this run, then cancelled")
    c.remote("flathub", "flathub", "flat")
    c.preinstall("flathub", RTLOC, alone=True)
    before = c.snapshot()
    out = c.install(act="cancel")
    c.check("cancelled mid-download", c.stalled and out.error == "cancelled")
    c.check("the earlier .Locale survives", f"installed {RTLOC}" in c.snapshot())
    kept_and_reported(c, before, out, [RT, APPLOC])
    c.check("the earlier .Locale is not reported", RTLOC not in reported(out)[0])


@case("review 4: the cleanup command")
def leftover_command():
    c = Case("leftover-command", "a .Locale was there before the killed run; run the printed command as it is")
    c.remote("flathub", "flathub", "flat")
    c.preinstall("flathub", RTLOC, alone=True)
    c.install(on_middownload=lambda p: p.kill())
    refs, _, message = reported(next_run(c))
    command = message.split("run: ")[-1].split(";")[0].split()
    c.check("a command is given", command[:3] == ["flatpak", "uninstall", "--user"])
    c.fp("uninstall", "-y", "--noninteractive", *command[3:])
    c.check("the reported refs are gone", refs and not any(f"installed {r}" in c.snapshot() for r in refs))
    c.check("the earlier .Locale survives", f"installed {RTLOC}" in c.snapshot())


@case("review 4: kept refs are reported")
def runtime_taken_into_use():
    c = Case("used-during-run", "another app starts using the new runtime, then this install is cancelled")
    other = "app/org.t.Other/x86_64/stable"
    publish(f"{T}/www/full", other, app_meta(RT).replace(APPID, "org.t.Other"), "right")
    summary(f"{T}/www/full", "right")
    for marker in ("middownload",):
        if os.path.exists(f"{T}/{marker}"):
            os.unlink(f"{T}/{marker}")
    open(f"{T}/slow", "w").close()
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    proc.send("confirm")
    for _ in range(600):
        if os.path.exists(f"{T}/middownload"):
            break
        time.sleep(0.05)
    c.remote("full", "full", "right")
    c.preinstall("full", other)
    proc.send("cancel")
    time.sleep(0.5)
    os.unlink(f"{T}/slow")
    out = proc.finish()
    c.show(out)
    refs, remotes, _ = reported(out)
    c.check("cancelled", out.error == "cancelled")
    c.check("the runtime in use stays", f"installed {RT}" in c.snapshot())
    c.check("every kept ref is reported", {RT, RTLOC} <= set(refs) and "flathub" in remotes)
    c.check("the app's own extension is kept and reported too",
            f"installed {APPLOC}" in c.snapshot() and APPLOC in refs)


@case("review 5: replaced during a live run")
def replaced_during_the_run():
    for end in ("failed", "cancelled"):
        c = Case(f"replaced-then-{end}", f"another process reinstalls the runtime this run installed; then it is {end}")
        if os.path.exists(f"{T}/middownload"):
            os.unlink(f"{T}/middownload")
        open(f"{T}/slow", "w").close()
        proc = Proc(c, c.file())
        proc.until("flathub_consent_required")
        proc.send("allow_flathub")
        proc.until("plan")
        proc.send("confirm")
        for _ in range(600):
            if os.path.exists(f"{T}/middownload"):
                break
            time.sleep(0.05)
        before = c.snapshot().get(f"installed {RT}")
        c.fp("uninstall", "-y", "--noninteractive", "--force-remove", "--no-related", RT)
        c.preinstall("flathub", RT, alone=True)
        c.check("replaced at the same origin and commit while the run is live",
                before and c.snapshot().get(f"installed {RT}") == before and proc.p.poll() is None)
        if end == "failed":
            stop_server()
        else:
            proc.send("cancel")
            time.sleep(0.5)
        os.unlink(f"{T}/slow")
        out = proc.finish()
        if end == "failed":
            start_server()
        c.show(out)
        refs, remotes, message = reported(out)
        c.check(f"the run {end}", not out.installed and (out.error == "cancelled") == (end == "cancelled"))
        c.check("the runtime survives", c.snapshot().get(f"installed {RT}") == before)
        ours = [v for k, v in c.snapshot().items() if k.startswith('config [remote "pond-')]
        c.check("our remote stays, hidden", len(ours) == 1 and "noenumerate=true" in ours[0])
        c.check("it is reported, with its remote and the command",
                RT in refs and "flathub" in remotes and "flatpak uninstall --user --no-related" in message)


@case("review 6: leftovers are not lost")
def installed_from_elsewhere_since():
    c = Case("leftovers-app-elsewhere", "killed run; the same app is then installed from another source")
    c.install(on_middownload=lambda p: p.kill())
    c.remote("full", "full", "right")
    c.preinstall("full", APP)
    out = next_run(c)
    c.check("the runtimes are still reported", {RT, RTLOC} <= set(reported(out)[0]))
    c.check("nothing is removed", {f"installed {r}" for r in (APP, RT, RTLOC)} <= set(c.snapshot()))


@case("review 6: leftovers are not lost")
def report_that_cannot_be_written():
    c = Case("leftovers-closed-pipe", "the run that should report has nobody reading it")
    c.install(on_middownload=lambda p: p.kill())
    path = c.file()
    digest = hashlib.sha256(open(path, "rb").read()).hexdigest()
    read, write_end = os.pipe()
    os.close(read)
    subprocess.run([PM, "flatpakref", "install", path, "--sha256", digest], env=c.env, stdin=subprocess.DEVNULL,
                   stdout=write_end, stderr=subprocess.DEVNULL, timeout=60)
    os.close(write_end)
    c.check("the next run reports them", RT in reported(next_run(c))[0])
    c.check("and only that once", not next_run(c).event("leftovers"))


@case("review 6: leftovers are not lost")
def changed_since():
    c = Case("leftovers-changed", "killed run; the runtime is then updated")
    c.install(on_middownload=lambda p: p.kill())
    publish(f"{T}/www/flathub", RT, rt_meta(), "flat")
    summary(f"{T}/www/flathub", "flat")
    c.fp("update", "-y", "--noninteractive", "--no-deps", "--no-related", RT)
    out = next_run(c)
    refs, _, message = reported(out)
    changed = (out.event("leftovers") or {}).get("changed", [])
    c.check("listed as changed, not as something to remove", RT in changed and RT not in refs)
    command = message.split("run: ")[-1] if "run: " in message else ""
    c.check("named in the message, outside the command", RT in message and RT not in command.split())
