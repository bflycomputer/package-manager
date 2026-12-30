"""Checked updates. Loaded by harness.py."""


# ---------------------------------------------------------------- item 3: updates
def update_setup(name, title, scenario, target):
    c = Case(name, title)
    assert c.install().installed, "setup install failed"
    repo, ref, meta, key = (("app", APP, app_meta(RT), "right") if target == "app"
                            else ("flathub", RT, rt_meta(), "flat"))
    if scenario in ("good", "wrong-summary", "wrong-commit"):
        publish(f"{T}/www/{repo}", ref, meta, key if scenario == "good" else "wrong")
        summary(f"{T}/www/{repo}", "wrong" if scenario == "wrong-summary" else key)
    if scenario == "offline":
        stop_server()
    return c, ref


EXPECT = {"good": "updated", "unchanged": "up-to-date", "offline": "source_unreachable",
          "wrong-summary": "signature", "wrong-commit": "signature"}


def update_case(scenario, target, runner, check_name=None):
    name = check_name or f"update-{runner}-{scenario}-{target}"
    c, ref = update_setup(name, f"{scenario} {target} update through {runner}", scenario, target)
    held = c.snapshot()[f"installed {ref}"]
    if runner == "cli":
        p = c.fp("update", "-y", "--noninteractive", check=False)
        print(f"    flatpak update exit={p.returncode}")
        lines = unit(c, "flatpakref::update::tests::verify_refs_from_environment")
        states = [l.split()[-1] for l in lines if l.startswith("VERIFY ")]
        bad = [s for s in states if s != "ok"]
        changed = c.snapshot()[f"installed {ref}"] != held
        said = "signature" if "signature" in bad else bad[0] if bad else "updated" if changed else "up-to-date"
        # A failed exit status is a failure whatever the check finds.
        if p.returncode:
            said = "signature" if "check signature" in p.stdout + p.stderr else "other"
    else:
        lines = unit(c, "flatpakref::update::tests::checked_update_from_environment", POND_PM_UPDATE_REF=ref)
        line = next(l for l in lines if l.startswith("RESULT "))
        said = {"Updated": "updated", "UpToDate": "up-to-date"}.get(line.split()[1], line.split()[-1])
    print(f"    reported: {said}")
    if scenario == "offline":
        start_server()
    return c, said, c.snapshot()[f"installed {ref}"] != held


@case("3 updates")
def regression_wrong_key_update_reports_failure():
    for runner in ("checked_user_update", "cli"):
        for scenario in ("wrong-summary", "wrong-commit"):
            for target in ("app", "runtime"):
                c, said, applied = update_case(
                    scenario, target, runner, f"regression_wrong_key_update_reports_failure-{runner}-{scenario}-{target}")
                c.check(f"reports a signature failure (said: {said})", said == "signature")
                c.check("wrong-key commit not installed", not applied)


@case("3 updates")
def updates_not_misreported():
    for runner in ("checked_user_update", "cli"):
        for scenario in ("good", "unchanged", "offline"):
            for target in ("app", "runtime"):
                name = f"regression_offline_update_reports_failure-{runner}-{target}" if scenario == "offline" else None
                c, said, applied = update_case(scenario, target, runner, name)
                c.check(f"reports {EXPECT[scenario]} (said: {said})", said == EXPECT[scenario])
                c.check("commit changed only for a good update", applied == (scenario == "good"))


@case("review: 3 update with system runtime")
def system_runtime_update():
    c = Case("update-with-system-runtime", "per-user app whose runtime is installed system-wide")
    c.preinstall("flathub", RT, RTLOC, scope="system", alone=True)
    c.check("installed", c.install().installed and f"installed {RT}" not in c.snapshot())
    publish(f"{T}/www/app", APP, app_meta(RT), "right")
    summary(f"{T}/www/app", "right")
    held = c.snapshot()[f"installed {APP}"]
    lines = unit(c, "flatpakref::update::tests::checked_update_from_environment", POND_PM_UPDATE_REF=APP)
    said = next(l for l in lines if l.startswith("RESULT "))
    print("   ", said)
    c.check("the update reports success", said == "RESULT Updated")
    c.check("the new commit is installed", c.snapshot()[f"installed {APP}"] != held)
