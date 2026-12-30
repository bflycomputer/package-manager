"""What a journal test looks at and changes. Loaded by harness.py."""


# ---------------------------------------------------------------- new: the file and the protocol
# Things a repository can publish that Flatpak writes into a remote's configuration.
def rewrite(repo, key, kind):
    options = {"comment": ["--comment=Set by the repository"], "redirect": [f"--redirect-url={url('full')}"],
               "extra-key": [f"--gpg-import={T}/wrong.pub"]}[kind]
    run("flatpak", "build-update-repo", *options, f"--gpg-sign={key}@invalid", f"--gpg-homedir={T}/gpg", f"{T}/www/{repo}")


def journal_file(c):
    return f"{c.d}/data/pond-pm/flatpakref.journal"


# ---------------------------------------------------------------- security review findings
def user_remote(c, name):
    """A user remote's settings and keyring, or None."""
    found = c.snapshot()
    config = found.get(f'config [remote "{name}"]')
    return config and (config, found.get(f"repo/{name}.trustedkeys.gpg"))


def pond_name(repo="app", key="right"):
    """The name of the remote added for a file."""
    return f"pond-{APPID}-{hashlib.sha256((url(repo) + ' ' + FPR[key]).encode()).hexdigest()[:8]}-origin"


def paused(c, point, change):
    """A confirmed install that stops at `point`; `change` runs there. None if it never got there."""
    flag = f"{c.d}/paused"
    proc = Proc(c, c.file(), env={"POND_PM_TEST_PAUSE": f"{point}:{flag}"})
    reached = False
    while True:
        try:
            event = proc.next(timeout=0.05)
        except queue.Empty:
            if os.path.exists(flag) and not reached:
                reached = True
                change()
                os.unlink(flag)
            continue
        if event is None:
            break
        if event["event"] == "flathub_consent_required":
            proc.send("allow_flathub")
        if event["event"] == "plan":
            proc.send("confirm")
    out = proc.finish()
    c.show(out)
    return out if reached else None
