"""The dependency walk over installed refs. Loaded by harness.py."""


@case("lib: dependency walk")
def walk_installed():
    for label, rogue in (("clean", False), ("rogue-extension", True)):
        c = Case(f"walk-{label}", f"the walk over an installed app: {label}")
        c.remote("full", "full", "right")
        c.preinstall("full", APP)
        if rogue:
            c.remote("rogue", "rogue", "wrong")
            c.preinstall("rogue", GLX, alone=True)
        lines = unit(c, "flatpakref::walk::tests::accounts_for_an_installed_app_from_environment",
                     POND_PM_APP_REF=APP, **source_env("full", "right"))
        refusals = told(lines, "REFUSE")
        c.check("the walk ran", "ACCOUNTED" in lines)
        if rogue:
            c.check("the rogue extension is named", any(GLX in r for r in refusals))
        else:
            c.check("nothing is refused", not refusals)
