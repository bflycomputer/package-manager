"""Which remotes are ours. Loaded by harness.py."""


@case("review: 1 remote ownership")
def remote_added_during_consent():
    for label, repo, key in (("same", "flathub", "flat"), ("different", "rogue", "wrong")):
        c = Case(f"flathub-added-during-consent-{label}", f"someone adds a {label} flathub remote while consent is pending")
        proc = Proc(c, c.file())
        proc.until("flathub_consent_required")
        c.fp("remote-add", f"--gpg-import={T}/{key}.pub", "flathub", url(repo))
        theirs = user_remote(c, "flathub")
        proc.send("allow_flathub")
        while event := proc.next():
            if event["event"] == "plan":
                proc.send("confirm")
        out = proc.finish()
        c.show(out)
        print("    theirs:", theirs, "\n    after: ", user_remote(c, "flathub"))
        c.check("their remote remains, unchanged", user_remote(c, "flathub") == theirs)
        if label == "same":
            c.check("the install uses it", out.installed)
        else:
            c.check("the install does not succeed", not out.installed and out.error)


@case("review: 1 remote ownership")
def remote_added_after_kill():
    c = Case("killed-before-adding-flathub", "killed just before adding flathub; someone else then adds one")
    out = c.install(env={"POND_PM_TEST_ABORT": "before-add-remote-flathub"})
    c.check("killed in the window", out.code == -6 and user_remote(c, "flathub") is None)
    c.fp("remote-add", f"--gpg-import={T}/wrong.pub", "flathub", url("rogue"))
    theirs = user_remote(c, "flathub")
    c.install(act="decline")
    c.check("the next run keeps their remote, unchanged", user_remote(c, "flathub") == theirs)
    c = Case("killed-before-adding-identical-flathub", "same window; someone then adds an identical flathub")
    c.install(env={"POND_PM_TEST_ABORT": "before-add-remote-flathub"})
    c.fp("remote-add", f"--gpg-import={T}/flat.pub", "flathub", url("flathub"))
    theirs = user_remote(c, "flathub")
    c.install(act="decline")
    c.check("the next run keeps their identical remote", user_remote(c, "flathub") == theirs)
    for label in ("complete", "without-key"):
        c = Case(f"killed-right-after-adding-flathub-{label}", f"killed as soon as flathub was added ({label})")
        c.install(env={"POND_PM_TEST_ABORT": "after-add-remote-flathub"})
        c.check("killed with our remote present", user_remote(c, "flathub"))
        if label == "without-key":  # what a kill between the config and the key import leaves
            os.unlink(f"{c.user}/repo/flathub.trustedkeys.gpg")
        proc = Proc(c, c.file())
        proc.p.stdin.close()
        proc.finish()
        c.check("the next run removes it", user_remote(c, "flathub") is None)
    for label in ("in-use", "unused"):
        c = Case(f"killed-after-adding-flathub-{label}", f"killed after our flathub was added and used; then {label}")
        out = c.install(on_middownload=lambda p: p.kill())
        c.check("killed with our remote present", out.code == -9 and user_remote(c, "flathub"))
        if label == "unused":  # the user removed what had been installed from it
            c.fp("uninstall", "-y", "--noninteractive", "--force-remove", RT)
        _, remotes, _ = reported(next_run(c))
        if label == "unused":
            c.check("the next run removes it", user_remote(c, "flathub") is None)
        else:
            kept = c.snapshot().get('config [remote "flathub"]', "")
            c.check("the next run keeps it and reports it", kept and "flathub" in remotes)
            c.check("no longer marked or pinned", "url-is-set" not in kept and "pond-pm:" not in kept)


@case("review 2: repository rewrites our remote")
def rewritten_remotes():
    for kind in ("comment", "redirect", "extra-key"):
        for act in ("decline", "cancel"):
            c = Case(f"rewrite-{kind}-{act}", f"the reviewed repository rewrites the remote ({kind}); {act}")
            rewrite("app", "right", kind)
            before = c.snapshot()
            out = c.install(act=act)
            if act == "decline" or kind == "extra-key":  # an added key refuses the plan, so nothing installs
                c.restored(before)
            else:
                kept_and_reported(c, before, out, [RT, RTLOC, APPLOC])
                ours = next((v for k, v in c.snapshot().items() if k.startswith('config [remote "pond-')), "")
                c.check("our remote is still marked, with the reviewed URL", "pond-pm:" in ours and f"url={url('app')} " in ours + " ")
                c.fp("uninstall", "-y", "--noninteractive", "--no-related", *reported(out)[0])
                c.check("it goes with its last ref", not any(k.startswith('config [remote "pond-') for k in c.snapshot()))
            c.check("no journal remains", not os.path.exists(journal_file(c)))
    c = Case("rewrite-flathub-comment", "Flathub sets a comment; consented, then declined")
    rewrite("flathub", "flat", "comment")
    before = c.snapshot()
    c.install(act="decline")
    c.restored(before)
    for kind in ("comment", "redirect"):
        c = Case(f"rewrite-{kind}-success", f"install from a repository that rewrites the remote ({kind})")
        rewrite("app", "right", kind)
        out = c.install()
        configs = {k: v for k, v in c.snapshot().items() if k.startswith("config [remote")}
        ours = next((v for k, v in configs.items() if '"pond-' in k), "")
        c.check("installed, and the remote keeps the reviewed URL", out.installed and f"url={url('app')} " in ours + " ")
        c.check("Flathub is left free to redirect",
                "url-is-set" not in configs.get('config [remote "flathub"]', "url-is-set"))


@case("review 4: a reused remote is hidden")
def reused_remote():
    name = f"pond-{APPID}-{hashlib.sha256((url('app') + ' ' + FPR['right']).encode()).hexdigest()[:8]}-origin"
    c = Case("reused-remote", "a retry reuses the remote a killed run left behind")
    c.install(on_middownload=lambda p: p.kill())
    c.check("the remote stayed", user_remote(c, name))
    c.check("the retry installs", c.install().installed)
    c.check("and hides it", "noenumerate=true" in (user_remote(c, name) or ("",))[0])
    c = Case("reused-remote-killed", "the retry that reuses it is killed too")
    c.install(on_middownload=lambda p: p.kill())
    c.install(on_middownload=lambda p: p.kill())
    next_run(c)
    c.check("the next run hides it again", "noenumerate=true" in (user_remote(c, name) or ("",))[0])
    c = Case("reused-their-remote", "an identical remote that someone else added is reused as it is")
    c.fp("remote-add", f"--gpg-import={T}/right.pub", name, url("app"))
    theirs = user_remote(c, name)
    c.check("installed", c.install().installed)
    c.check("their remote is unchanged", theirs and user_remote(c, name)[0] == theirs[0])


@case("review 6: only our own remote is written")
def flathub_replaced_before_release():
    c = Case("release-theirs", "someone replaces the flathub this run added, just before it is released")
    theirs = []

    def replace():
        c.fp("remote-delete", "--force", "flathub")
        c.fp("remote-add", f"--gpg-import={T}/flat.pub", "--comment=theirs", "flathub", url("flathub"))
        run("ostree", "config", f"--repo={c.user}/repo", '--group=remote "flathub"', "set", "url-is-set", "true")
        theirs.append(user_remote(c, "flathub"))

    out = paused(c, "release-flathub", replace)
    c.check("installed", out and out.installed)
    c.check("their flathub is unchanged", theirs and user_remote(c, "flathub") == theirs[0])


@case("review 6: only our own remote is written")
def conflicting_remote_is_left_visible():
    c = Case("conflict-not-hidden", "a marked remote of the same name that now points elsewhere")
    c.fp("remote-add", f"--gpg-import={T}/wrong.pub", "--comment=pond-pm:earlier", pond_name(), url("rogue"))
    theirs = user_remote(c, pond_name())
    out = c.install()
    c.check("remote_conflict", out.error == "remote_conflict")
    c.check("it is not changed", user_remote(c, pond_name()) == theirs)


@case("review 6: only our own remote is written")
def remote_deleted_before_a_write():
    for point, name in (("pin", "flathub"), ("release", "flathub"), ("hide", None)):
        name = name or pond_name()
        c = Case(f"deleted-before-{point}", f"the remote is deleted just before the {point} write")
        out = paused(c, f"{point}-{name}", lambda: c.fp("remote-delete", "--force", name))
        c.check("the point was reached", out is not None)
        c.check("no stub of it is written back", f'config [remote "{name}"]' not in c.snapshot())


@case("review 6: only our own remote is written")
def remote_added_before_ours():
    c = Case("added-before-ours", "someone adds flathub just before this run adds it")
    theirs = []

    def add():
        c.fp("remote-add", f"--gpg-import={T}/flat.pub", "--comment=theirs", "flathub", url("flathub"))
        theirs.append(user_remote(c, "flathub"))

    out = paused(c, "add-flathub", add)
    c.check("installed", out and out.installed)
    c.check("their flathub is unchanged", theirs and user_remote(c, "flathub") == theirs[0])


@case("review 6: only our own remote is written")
def remote_replaced_before_removal():
    c = Case("replaced-before-removal", "someone replaces our remote just before the sweep removes it")
    name, theirs = pond_name(), []
    c.install(env={"POND_PM_TEST_ABORT": f"after-add-remote-{name}"})

    def replace():
        c.fp("remote-delete", "--force", name)
        c.fp("remote-add", f"--gpg-import={T}/right.pub", name, url("app"))
        theirs.append(user_remote(c, name))

    flag = f"{c.d}/paused"
    proc = Proc(c, c.file(), env={"POND_PM_TEST_PAUSE": f"remove-{name}:{flag}"})
    proc.p.stdin.close()
    for _ in range(200):
        if os.path.exists(flag):
            replace()
            os.unlink(flag)
            break
        time.sleep(0.05)
    proc.finish()
    c.check("their remote stays", theirs and user_remote(c, name) == theirs[0])


OTHER_APP = "app/org.t.Other/x86_64/stable"


def download_only(c, remote, repo):
    """Another process downloads an unrelated app from `remote` and does not deploy it."""
    c.fp("install", "-y", "--noninteractive", "--no-deploy", "--no-deps", "--no-related", remote, OTHER_APP)
    return f"repo/refs/remotes/{remote}/{OTHER_APP}"


def publish_other(repo, key, payload=0):
    publish(f"{T}/www/{repo}", OTHER_APP, app_meta(RT).replace(APPID, "org.t.Other"), key, payload=payload)
    summary(f"{T}/www/{repo}", key)


@case("review 6: other downloads survive")
def undeployed_download_survives():
    for act in ("decline", "cancel"):
        c = Case(f"no-deploy-{act}", f"someone's downloaded, undeployed app; then this install is {act}ed")
        publish_other("full", "right")
        c.remote("full", "full", "right")
        ref = download_only(c, "full", "full")
        held = c.snapshot().get(ref)
        c.install(act=act)
        c.check("their download is still there", held and c.snapshot().get(ref) == held)


@case("review 6: other downloads survive")
def download_from_our_flathub_survives():
    c = Case("no-deploy-our-remote", "someone downloads from the flathub this run added; then it is declined")
    publish_other("flathub", "flat")
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    ref = download_only(c, "flathub", "flathub")
    proc.send("cancel")
    proc.finish()
    c.check("their download is still there", ref in c.snapshot())
    c.check("the remote it needs stays", user_remote(c, "flathub"))


@case("review 6: other downloads survive")
def active_download_survives():
    c = Case("other-active-download", "someone else's download is in progress while this install is declined")
    publish_other("full", "right", payload=6 * 1024 * 1024)
    c.remote("full", "full", "right")
    if os.path.exists(f"{T}/middownload"):
        os.unlink(f"{T}/middownload")
    open(f"{T}/slow", "w").close()
    other = subprocess.Popen(["flatpak", "install", "--user", "-y", "--noninteractive", "--no-deps", "--no-related",
                              "full", OTHER_APP], env=c.env, stdin=subprocess.DEVNULL,
                             stdout=open(f"{c.d}/other.log", "w"), stderr=subprocess.STDOUT)
    for _ in range(400):
        if os.path.exists(f"{T}/middownload"):
            break
        time.sleep(0.05)
    proc = Proc(c, c.file())
    proc.until("flathub_consent_required")
    proc.send("allow_flathub")
    proc.until("plan")
    proc.send("cancel")
    proc.finish()
    c.check("their download is still running", other.poll() is None)
    os.unlink(f"{T}/slow")
    c.check("and then completes", other.wait(timeout=90) == 0 and f"installed {OTHER_APP}" in c.snapshot())
