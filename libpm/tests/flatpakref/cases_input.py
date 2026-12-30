"""Early, endless and cancelling input. Loaded by harness.py."""


@case("review: 5 early answer")
def early_confirm():
    c = Case("early-confirm", "a confirm written before the plan and still unread when the plan is shown")
    proc = Proc(c, c.file(), env={"POND_PM_TEST_INPUT_DELAY_MS": "1500"})
    proc.until("flathub_consent_required")
    # Written together. The first line fills one 4096-byte read, so the confirm is still unread
    # in the pipe, and certainly precedes the plan.
    answer = lambda name: json.dumps({"command": name, "sha256": proc.digest})
    proc.p.stdin.write(answer("allow_flathub").ljust(4095) + "\n" + answer("confirm") + "\n")
    proc.p.stdin.flush()
    proc.until("plan")
    time.sleep(5)
    proc.p.stdin.close()
    out = proc.finish()
    c.show(out)
    c.check("the early confirm is not accepted", out.error == "cancelled" and f"installed {APP}" not in c.snapshot())


@case("review: 5 early answer")
def half_written_confirm():
    c = Case("half-written-confirm", "a confirm started before the plan and finished after it")
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    line = json.dumps({"command": "confirm", "sha256": proc.digest})
    proc.p.stdin.write(json.dumps({"command": "allow_flathub", "sha256": proc.digest}) + "\n" + line[:10])
    proc.p.stdin.flush()
    proc.until("plan")
    proc.p.stdin.write(line[10:] + "\n")
    proc.p.stdin.close()
    out = proc.finish()
    c.show(out)
    c.check("the early confirm is not accepted", out.error == "cancelled" and f"installed {APP}" not in c.snapshot())


@case("review 2: endless input")
def endless_input():
    for label, source in (("zero", ["cat", "/dev/zero"]), ("yes", ["yes"]), ("long-line", ["head", "-c", "200000", "/dev/zero"])):
        c = Case(f"endless-{label}", f"standard input from {' '.join(source)}")
        path = c.file()
        digest = hashlib.sha256(open(path, "rb").read()).hexdigest()
        before = c.snapshot()
        feed = subprocess.Popen(source, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        p = subprocess.Popen([PM, "flatpakref", "install", path, "--sha256", digest, "--confirm-timeout", "3"],
                             env=c.env, stdin=feed.stdout, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                             text=True, preexec_fn=limit_memory)
        try:
            out = p.communicate(timeout=30)[0]
        except subprocess.TimeoutExpired:
            p.kill()
            out = ""
        feed.kill()
        last = json.loads(out.splitlines()[-1]) if out.strip() else {}
        c.check(f"usage, exit 1 (said {last.get('code')})", last.get("code") == "usage" and p.returncode == 1)
        c.restored(before)
    c = Case("endless-after-confirm", "a flood after the final confirmation does not stop the install")
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    proc.send("confirm")
    try:
        proc.p.stdin.write("junk\n" * 40000)
        proc.p.stdin.close()
    except (BrokenPipeError, ValueError):
        pass
    c.check("installed", proc.finish().installed)


@case("review 3: cancel during the commit fetch")
def cancel_commit_fetch():
    c = Case("cancel-commit-fetch", "cancel while the commit is being fetched")
    for name in ("commit-requested",):
        if os.path.exists(f"{T}/{name}"):
            os.unlink(f"{T}/{name}")
    before = c.snapshot()
    open(f"{T}/slow-commit", "w").close()
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    for _ in range(600):
        if os.path.exists(f"{T}/commit-requested"):
            break
        time.sleep(0.05)
    c.check("cancelled during the fetch", os.path.exists(f"{T}/commit-requested"))
    proc.send("cancel")
    out = proc.finish()
    os.unlink(f"{T}/slow-commit")
    c.show(out)
    c.check(f"cancelled (said {out.error})", out.error == "cancelled" and not out.event("plan"))
    c.restored(before)
