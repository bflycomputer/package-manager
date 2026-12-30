"""Extension runtimes, fixed key sets and the shipped definition. Loaded by harness.py."""


@case("review: 4 extension runtime")
def extension_runtime():
    for label, repo, origin, ok in (("untrusted", "extra-data", "rogue", False),
                                    ("trusted", "extra-data", "flathub", True),
                                    ("not-installed", "extra-data", None, True),
                                    ("no-runtime", "extra-data-no-runtime", "rogue", True),
                                    ("own-runtime-untrusted", "extra-data-own-runtime", "rogue", False)):
        c = real_case(f"extension-runtime-{label}", f"extra-data extension whose runtime is {label}")
        if origin == "rogue":
            c.remote("rogue", "rogue", None)
        if origin:
            c.preinstall(origin, OTHER, alone=True)
        before = c.snapshot()
        out = c.install(repo=repo)
        if ok:
            c.check("accepted and installed", out.installed and f"installed {EXTRA}" in c.snapshot())
        else:
            refused(c, out, OTHER, "rogue")
            c.restored(before)


@case("review: 6 fixed key sets")
def fixed_key_sets():
    for name, repo, key in [*((n, f"group-{n}", "future-key") for n in ODD_GROUPS), ("extra-data", "extra-data-odd", "future-key")]:
        c = real_case(f"unknown-key-{name}", f"unknown key in the {name} group")
        c.preinstall("flathub", OTHER, alone=True)
        before = c.snapshot()
        out = c.install(repo=repo)
        refused(c, out, key)
        c.restored(before)
    c = Case("free-form-groups", "free-form names and the known keys of fixed groups are accepted")
    c.check("accepted and installed", c.install(repo="group-free").installed)


@case("review: shipped definition")
def shipped_definition():
    for initialized in (False, True):
        state = "initialized" if initialized else "never initialized"
        with shipped("flathub.flatpakrepo", definition("flat")):
            c = fresh_system(f"shipped-{'initialized' if initialized else 'uninitialized'}",
                             f"Flathub only in remotes.d, system repository {state}", initialized)
            system = c.system_state()
            out = c.install()
            c.check("consent is asked and the app installs", out.event("flathub_consent_required") and out.installed)
            c.check("system installation untouched", c.system_state() == system)
        with shipped("flathub.flatpakrepo", definition("wrong")):
            c = fresh_system(f"shipped-wrong-key-{int(initialized)}", f"remotes.d definition with another key, {state}", initialized)
            before = c.snapshot()
            out = c.install()
            c.check("flathub_unavailable, no consent asked",
                    out.error == "flathub_unavailable" and not out.event("flathub_consent_required"))
            c.restored(before)
    with shipped("flathub.flatpakrepo", definition("flat")):
        c = fresh_system("shipped-removed", "the system applied the definition and then removed the remote", True)
        with open(f"{c.system}/repo/config", "a") as config:
            config.write("xa.applied-remotes=flathub;\n")
        out = c.install()
        c.check("flathub_unavailable, no consent asked",
                out.error == "flathub_unavailable" and not out.event("flathub_consent_required"))
    real = os.environ.get("SHIPPED_REMOTES")
    if real:
        with shipped("flathub.flatpakrepo", open(f"{real}/flathub.flatpakrepo").read()):
            c = fresh_system("shipped-real", "this host's shipped definition with the release binary", False)
            proc = Proc(c, c.file(), binary=PM_RELEASE)
            while event := proc.next():
                if event["event"] == "flathub_consent_required":
                    proc.send("deny_flathub")
            out = proc.finish()
            c.show(out)
            c.check("the pinned fingerprint matches the shipped definition",
                    out.event("flathub_consent_required") and out.error == "flathub_consent_denied")


def fresh_layout(name, title):
    """A system installation as a fresh machine has it: only exports/, and not writable by this user."""
    c = fresh_system(name, title, False)
    os.makedirs(f"{c.system}/exports/share")
    return c


@contextlib.contextmanager
def read_only(path):
    mode = os.stat(path).st_mode
    os.chmod(path, 0o555)
    try:
        yield
    finally:
        os.chmod(path, mode)


@case("fresh system layout")
def only_exports_installs():
    with shipped("flathub.flatpakrepo", definition("flat")):
        c = fresh_layout("fresh-exports-only", "the system installation holds only exports/; no user installation yet")
        shutil.rmtree(c.user)
        with read_only(c.system):
            seen = c.pm("inspect", c.file()).event("inspected") or {}
            c.check("inspect lists the installations", seen.get("installed") is False)
            out = c.install()
        c.check("consent is asked and the app installs", out.event("flathub_consent_required") and out.installed)
        c.check("system installation untouched", sorted(os.listdir(c.system)) == ["exports"])


@case("fresh system layout")
def content_without_a_repository_is_refused():
    def deployed(c, kind):
        os.makedirs(f"{c.system}/{kind}/org.t.Platform.GL.rogue/x86_64/1/abc/files")

    def unreadable_repo(c):
        run("ostree", "init", f"--repo={c.system}/repo", "--mode=bare-user-only")
        os.unlink(f"{c.system}/repo/config")

    changes = {kind: functools.partial(deployed, kind=kind) for kind in ("app", "runtime", "extension")}
    changes["repo-without-config"] = unreadable_repo
    changes["unknown-entry"] = lambda c: write(f"{c.system}/unknown", "")
    changes["exports-is-a-file"] = lambda c: (shutil.rmtree(f"{c.system}/exports"), write(f"{c.system}/exports", ""))
    changes["unreadable"] = lambda c: os.chmod(c.system, 0)
    for label, change in changes.items():
        with shipped("flathub.flatpakrepo", definition("flat")):
            c = fresh_layout(f"fresh-{label}", f"no readable repo/config, and {label}")
            change(c)
            before = c.snapshot()
            out = c.install()
            if label == "unreadable":
                os.chmod(c.system, 0o755)
            c.check("refused as dependency_check_failed", out.error == "dependency_check_failed")
            c.check("no objects downloaded", not c.downloaded())
            c.restored(before)
