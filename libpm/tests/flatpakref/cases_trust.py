"""Which remotes and definitions are trusted. Loaded by harness.py."""


@case("lib: trust rules")
def remote_trust():
    c = Case("remote-trust", "which remotes count as one source: URL, key, verification and enabled")
    c.remote("good", "app", "right")
    c.remote("wrong-key", "rogue", "wrong")
    c.fp("remote-modify", f"--url={url('app')}", "wrong-key")
    c.remote("no-verify", "app", None)
    c.remote("other-url", "full", "right")
    c.remote("disabled", "app", "right")
    c.fp("remote-modify", "--disable", "disabled")
    lines = unit(c, "flatpakref::trust::tests::judges_remotes_from_environment",
                 **source_env("app", "right", POND_PM_REMOTES="good wrong-key no-verify other-url disabled absent"))
    said = {l.split()[0]: l.split()[1] for l in told(lines, "REMOTE")}
    c.check("the exact source is trusted", said.get("good") == "true")
    for name in ("wrong-key", "no-verify", "other-url", "disabled", "absent"):
        c.check(f"{name} is not trusted", said.get(name) == "false")


@case("lib: trust rules")
def shipped_key():
    for label, key, expect in (("pinned", "flat", "accepted"), ("another", "wrong", "refused")):
        with shipped("flathub.flatpakrepo", definition(key)):
            c = fresh_system(f"shipped-key-{label}", f"a shipped definition with the {label} key", False)
            said = told(unit(c, "flatpakref::trust::tests::reads_the_shipped_flathub_key_from_environment"), "SHIPPED")
            c.check(f"{expect}", said and said[0].startswith(expect))
