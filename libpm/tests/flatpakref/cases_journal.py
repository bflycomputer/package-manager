"""The journal and its sweep. Loaded by harness.py."""


def journal_step(c, step, **more):
    return unit(c, "flatpakref::journal::tests::journal_step_from_environment",
                POND_PM_STATE_DIR=f"{c.d}/state", POND_PM_STEP=step, **more)


def adding(c, name):
    return told(journal_step(c, "add", POND_PM_NAME=name, POND_PM_KEYRING=f"{T}/right.pub",
                             **source_env("app", "right")), "ADDED")


@case("lib: journal")
def journal_remotes():
    c = Case("journal-remote", "a journaled remote is removed; someone else's of the same name is not")
    before = c.snapshot()
    c.check("added", adding(c, "ours") == ["true"] and user_remote(c, "ours"))
    journal_step(c, "sweep")
    c.check("the sweep removes it", user_remote(c, "ours") is None)
    c.restored(before)
    adding(c, "ours")
    c.fp("remote-delete", "ours")
    c.remote("ours", "app", "right")
    theirs = user_remote(c, "ours")
    journal_step(c, "sweep")
    c.check("their identical replacement is kept", user_remote(c, "ours") == theirs)
    c.check("an existing remote is not added over", adding(c, "ours") == ["false"] and user_remote(c, "ours") == theirs)


@case("lib: journal")
def journal_refs():
    for label, matching in (("same", True), ("other-commit", False)):
        c = Case(f"journal-ref-{label}", f"a journaled ref whose installed commit is the {label}")
        c.preinstall("flathub", RT, scope="system", alone=True)
        c.remote("full", "full", "right")
        c.preinstall("full", RT, alone=True)
        commit = c.snapshot()[f"installed {RT}"]
        write(f"{c.d}/state/flatpakref.journal", f"app {APP}\nref {RT} full {commit if matching else '0' * 64}\n")
        said = journal_step(c, "sweep")
        c.check("the sweep keeps it", f"installed {RT}" in c.snapshot())
        event = next((json.loads(l) for l in said if l.startswith("{") and '"leftovers"' in l), {})
        listed, changed = RT in event.get("refs", []), RT in event.get("changed", [])
        c.check("reported" if matching else "another commit is reported only as changed",
                (listed, changed) == (matching, not matching))


@case("lib: journal")
def journal_rewritten_remotes():
    for kind in ("comment", "redirect", "extra-key"):
        c = Case(f"journal-rewritten-{kind}", f"the repository rewrites our remote ({kind}) before the sweep")
        before = c.snapshot()
        adding(c, "ours")
        rewrite("app", "right", kind)
        c.fp("remote-modify", "--update-metadata", "ours")
        journal_step(c, "sweep")
        c.check("the sweep still removes it", user_remote(c, "ours") is None)
        c.restored(before)


@case("lib: journal")
def journal_kept_flathub():
    c = Case("journal-kept-flathub", "the Flathub remote this run added is in use by the time of the sweep")
    journal_step(c, "add", POND_PM_NAME="flathub", POND_PM_KEYRING=f"{T}/flat.pub",
                 **source_env("flathub", "flat"))
    c.preinstall("flathub", RT, alone=True)
    journal_step(c, "sweep")
    kept = c.snapshot().get('config [remote "flathub"]', "")
    c.check("kept", f"url={url('flathub')}" in kept)
    c.check("no longer marked or pinned", "url-is-set" not in kept and "comment" not in kept)


@case("lib: journal")
def journal_related_and_corrupt():
    c = Case("journal-related", "a runtime and its .Locale are both journaled")
    c.preinstall("flathub", RT, scope="system", alone=True)
    c.remote("full", "full", "right")
    c.preinstall("full", RT, RTLOC, alone=True)
    now = c.snapshot()
    write(f"{c.d}/state/flatpakref.journal",
          f"app {APP}\nref {RTLOC} full {now[f'installed {RTLOC}']}\nref {RT} full {now[f'installed {RT}']}\n")
    said = journal_step(c, "sweep")
    c.check("the sweep succeeds", "SWEEP ok" in said)
    c.check("both refs are kept", {f"installed {RT}", f"installed {RTLOC}"} <= set(c.snapshot()))
    c.check("no journal remains", not os.path.exists(f"{c.d}/state/flatpakref.journal"))
    c = Case("journal-corrupt", "a journal that is not UTF-8")
    os.makedirs(f"{c.d}/state")
    open(f"{c.d}/state/flatpakref.journal", "wb").write(b"app \xff\xfe\n")
    first = journal_step(c, "sweep")
    c.check("reported once", any(l.startswith("SWEEP failed") and "set aside" in l for l in first))
    c.check("set aside, not deleted", os.path.exists(f"{c.d}/state/flatpakref.journal.corrupt"))
    c.check("the next sweep succeeds", "SWEEP ok" in journal_step(c, "sweep"))
