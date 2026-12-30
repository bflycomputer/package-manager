"""Sources, remotes and the release build. Loaded by harness.py."""


# ---------------------------------------------------------------- carried forward: after success
def remote_configs(snapshot):
    return {k: v for k, v in snapshot.items() if k.startswith("config [remote")}


@case("kept from round 1")
def kept():
    c = Case("remote-after-success-and-uninstall", "what remains after success, and uninstall removes the temporary remote")
    c.install()
    ours = [(k, v) for k, v in remote_configs(c.snapshot()).items() if re.search(r'"pond-.*-origin"', k)]
    print("   ", ours)
    c.check("temporary remote remains, noenumerate and verified",
            len(ours) == 1 and re.search(r"gpg-verify=true .*noenumerate=true", ours[0][1]))
    c.fp("uninstall", "-y", "--noninteractive", APPID)
    c.check("uninstall removed the temporary remote", ours and ours[0][0] not in c.snapshot())
    c = Case("no-consent", "runtime only on Flathub, no consent")
    before = c.snapshot()
    out = c.install(consent=False)
    c.check("stops without adding Flathub",
            out.error == "flathub_consent_denied" and out.event("flathub_consent_required") and not out.event("plan"))
    c.restored(before)
    c = Case("runtime-from-reviewed-repo", "runtime only in the reviewed repo")
    out = c.install(repo="full", consent=False)
    c.check("installed", out.installed)
    for name, title, setup in (
        ("pre-unverified", "origin verification off", lambda c: (c.remote("rogue", "rogue", None), c.preinstall("rogue", RT))),
        ("pre-deleted", "origin since deleted", lambda c: (c.remote("rogue", "rogue", None), c.preinstall("rogue", RT), c.fp("remote-delete", "--force", "rogue"))),
        ("pre-disabled", "origin since disabled", lambda c: (c.remote("flathub", "flathub", "flat"), c.preinstall("flathub", RT), c.fp("remote-modify", "--disable", "flathub"))),
        ("pre-url-wrong-key", "origin now has Flathub URL, wrong key", lambda c: (c.remote("rogue", "rogue", "wrong"), c.preinstall("rogue", RT), c.fp("remote-modify", f"--url={url('flathub')}", "rogue"))),
        ("pre-rewritten", "unverified origin rewritten to Flathub URL and key", lambda c: (c.remote("rogue", "rogue", None), c.preinstall("rogue", RT), c.fp("remote-modify", f"--url={url('flathub')}", "--gpg-verify", f"--gpg-import={T}/flat.pub", "rogue"))),
    ):
        c = Case(name, title)
        setup(c)
        before = c.snapshot()
        out = c.install(consent=False)
        c.check("not installed, nothing downloaded", out.error and not c.downloaded())
        c.restored(before)


@case("new: protocol")
def offline():
    c = Case("offline", "no network: a specific error and nothing changed")
    before = c.snapshot()
    stop_server()
    try:
        c.check("install reports source_unreachable", c.install().error == "source_unreachable")
        c.check("inspect works offline", c.pm("inspect", c.file()).final.get("app_id") == APPID)
    finally:
        start_server()
    c.restored(before)
    c.check("works once online again", c.install().installed)


@case("new: protocol")
def refusals_and_remotes():
    c = Case("remote-conflict", "a remote with our name points elsewhere")
    assert c.install().installed
    name = next(k for k in remote_configs(c.snapshot()) if '"pond-' in k).split('"')[1]
    c.fp("uninstall", "-y", "--noninteractive", "--no-related", APPID)
    c.fp("remote-add", "--if-not-exists", f"--gpg-import={T}/wrong.pub", name, url("rogue"))
    c.fp("remote-modify", f"--url={url('rogue')}", name)
    before = c.snapshot()
    c.check("remote_conflict", c.install().error == "remote_conflict")
    c.check("the existing remote is not modified", c.snapshot() == before)


@case("new: protocol")
def runtime_in_use_after_kill():
    """A killed run installed a runtime, and another app started using it before the next run."""
    other = "app/org.t.Other/x86_64/stable"
    c = Case("runtime-used-since-kill", "the next run keeps a runtime that another app now uses")
    publish(f"{T}/www/full", other, app_meta(RT).replace(APPID, "org.t.Other"), "right")
    summary(f"{T}/www/full", "right")
    c.install(on_middownload=lambda p: p.kill())
    c.check("killed after the runtime was installed", f"installed {RT}" in c.snapshot())
    c.remote("full", "full", "right")
    c.preinstall("full", other)
    out = c.install()
    c.check(f"the next run installs (said {out.error or out.final.get('result')})", out.installed)
    c.check("the other app and the runtime are still installed", {other, RT} <= set(commits_of(c.snapshot())))


@case("new: protocol")
def wrong_key_and_pristine():
    c = Case("wrong-key-file", "a file whose key does not sign the repository")
    before = c.snapshot()
    out = c.install(key="wrong")
    c.check(f"reports signature (said {out.error})", out.error == "signature")
    c.restored(before)


@case("new: release seam")
def release_seam():
    marker = b"POND_PM_TEST_FLATHUB_FPR"
    others = (b"POND_PM_TEST_ABORT", b"POND_PM_TEST_INPUT_DELAY_MS", b"POND_PM_TEST_PAUSE")
    c = Case("release-seam", "the test seam is absent from release builds")
    c.check("a release build with the seam feature does not compile", os.environ["SEAM_RELEASE"] == "refused")
    c.check("the seam name is in the test binary (control)", marker in open(PM, "rb").read())
    c.check("the seam name is not in the release binary", marker not in open(PM_RELEASE, "rb").read())
    for name in others:
        c.check(f"{name.decode()} is only in the test binary",
                name in open(PM, "rb").read() and name not in open(PM_RELEASE, "rb").read())
    # The release binary must ignore the variable, so the stand-in is not the pinned Flathub.
    before = c.snapshot()
    proc = Proc(c, c.file(), binary=PM_RELEASE, env={marker.decode(): FPR["flat"]})
    out = proc.finish()
    c.show(out)
    c.check("release binary refuses the stand-in Flathub despite the variable",
            out.error == "flathub_unavailable" and not out.event("flathub_consent_required"))
    c.restored(before)
