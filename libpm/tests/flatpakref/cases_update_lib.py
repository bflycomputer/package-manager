"""Checked updates and launch on refs installed by Flatpak itself. Loaded by harness.py."""


@case("lib: update")
def direct_update():
    for label, key in (("good", "right"), ("wrong-key", "wrong")):
        c = Case(f"direct-update-{label}", f"checked_user_update on a new commit signed with the {label} key")
        c.remote("full", "full", "right")
        c.preinstall("full", APP)
        held = c.snapshot()[f"installed {APP}"]
        publish(f"{T}/www/full", APP, app_meta(RT), key)
        summary(f"{T}/www/full", "right")
        lines = unit(c, "flatpakref::update::tests::checked_update_from_environment", POND_PM_UPDATE_REF=APP)
        said = next(l for l in lines if l.startswith("RESULT "))
        print("   ", said)
        changed = c.snapshot()[f"installed {APP}"] != held
        if label == "good":
            c.check("updated to the new commit", said == "RESULT Updated" and changed)
        else:
            c.check("reported as a failure, commit kept", said.startswith("RESULT error") and not changed)


@case("lib: launch")
def launch_installed():
    c = Case("launch-installed", "launch of an app installed by Flatpak itself")
    c.remote("full", "full", "right")
    c.preinstall("full", APP)
    launched = c.pm("launch", APPID, "--branch", "stable")
    marker = f"{c.d}/home/.var/app/{APPID}/data/launched"
    for _ in range(100):
        if os.path.exists(marker):
            break
        time.sleep(0.05)
    c.check("launch starts the app", launched.final.get("result") == "launched" and os.path.exists(marker))
    c.check("launch of an app not installed", c.pm("launch", "org.t.Absent").error == "not_installed")
    c.check("launch rejects an option as app ID", c.pm("launch", "--command=sh").error == "usage")
