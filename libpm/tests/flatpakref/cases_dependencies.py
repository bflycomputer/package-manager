"""Every dependency is accounted for. Loaded by harness.py."""


def legit(name, title, repo, refs, scope="user"):
    c = real_case(name, title, extra_installation=scope == "extra")
    if refs:
        c.remote("flathub", "flathub", "flat", scope=scope)
        c.preinstall("flathub", *refs, scope=scope, alone=True)
    out = c.install(repo=repo)
    c.check("accepted and installed", out.installed)
    c.check("nothing refused", not out.refusals)
    return out


FDO_SET = [r for r in ORDINARY if "gnome" not in r and "kde" not in r]
GNOME_SET = [r for r in ORDINARY if r != FDO and "kde" not in r] + [FDO]


@case("2 dependencies")
def ordinary_setups():
    legit("ordinary-fdo-installed", "freedesktop 25.08 with GL, codecs, locale, VAAPI, theme preinstalled (user)", "app-fdo", FDO_SET)
    legit("ordinary-fdo-system", "same, preinstalled system-wide", "app-fdo", FDO_SET, "system")
    legit("ordinary-fdo-extra", "same, in an extra system installation", "app-fdo", FDO_SET, "extra")
    legit("ordinary-fdo-fresh", "freedesktop 25.08, nothing preinstalled", "app-fdo", [])
    legit("ordinary-gnome-installed", "GNOME 49 with shared freedesktop GL and codecs preinstalled", "app-gnome", GNOME_SET)
    legit("ordinary-gnome-fresh", "GNOME 49, nothing preinstalled", "app-gnome", [])


def rogue_under(name, title, repo, runtime, ref):
    """An unverified extension under a point of the app or runtime is refused."""
    c = real_case(name, title)
    c.preinstall("flathub", runtime, alone=True)
    c.remote("rogue", "rogue", None)
    c.preinstall("rogue", ref, alone=True)
    before = c.snapshot()
    out = c.install(repo=repo)
    refused(c, out, ref, "rogue")
    c.restored(before)


@case("2 dependencies")
def ordinary_kde():
    legit("ordinary-kde-fresh", "KDE 6.9 with its real Flathub metadata", "app-kde", [])
    for v in KDE_ODD:
        legit(f"ordinary-kde-{v}", f"KDE {v} with its real Flathub metadata", f"app-kde{v}", [])
    for key, v in (("kde-platform-theme", "5.10"), ("kde-wayland-decoration", "6.11")):
        rogue_under(f"rogue-{key}", f"unverified extension under a KDE {v} point", f"app-kde{v}", KDE_ODD[v], ROGUE_REFS[key])


@case("2 exceptions")
def allowlist_exceptions():
    """New: each exception alone on a point, and the real `bundle` point, still match extensions."""
    c = real_case("exception-bundle-sdk-docs", "bundle point as on org.kde.Sdk.Docs")
    c.remote("flathub", "flathub", "flat")
    c.remote("rogue", "rogue", None)
    c.preinstall("rogue", ROGUE_REFS["kde-sdk-docs"], alone=True)
    out = c.install(repo="kde-docs")
    refused(c, out, ROGUE_REFS["kde-sdk-docs"], "rogue")
    for key in EXCEPTIONS:
        c = Case(f"exception-{key}", f"unverified extension on a point carrying the {key} exception")
        c.remote("flathub", "flathub", "flat")
        ref = f"runtime/{APPID}.Plugin.Rogue/x86_64/stable"
        c.remote("rogue", "rogue", None)
        c.preinstall("rogue", ref, alone=True)
        before = c.snapshot()
        out = c.install(repo=f"exception-{key}")
        refused(c, out, ref, "rogue")
        c.restored(before)


@case("2 dependencies")
def stale_driver():
    c = real_case("ordinary-stale-driver", "leftover GL driver from Flathub for an older NVIDIA version, runtime outdated")
    old = P + "GL.nvidia-100-00/x86_64/1.4"
    publish(f"{T}/www/flathub", old, ext_meta(old, FDO), "flat")
    summary(f"{T}/www/flathub", "flat")
    c.preinstall("flathub", FDO, old, alone=True)
    publish(f"{T}/www/flathub", FDO, REAL[FDO], "flat")
    summary(f"{T}/www/flathub", "flat")
    c.check("accepted and installed", c.install(repo="app-fdo").installed)


def rogue_case(key, scope="user", name=None):
    ref = ROGUE_REFS[key]
    c = real_case(name or f"rogue-{key}", f"unverified {ref.split('/', 1)[1]} installed ({scope})",
                  extra_installation=scope == "extra")
    if scope != "user":
        c.remote("flathub", "flathub", "flat", scope=scope)
    c.preinstall("flathub", FDO, GLDEF, scope=scope, alone=True)
    c.remote("rogue", "rogue", None, scope=scope)
    c.preinstall("rogue", ref, scope=scope, alone=True)
    before = c.snapshot()
    out = c.install(repo="app-fdo")
    refused(c, out, ref, "rogue")
    c.restored(before)


@case("2 dependencies")
def rogue_extensions():
    for key in ("gl-driver", "gl-driver-extra-branch", "stale-nvidia", "codecs", "locale", "gtk-theme",
                "extension-of-extension"):
        rogue_case(key)
    rogue_case("gl-driver", "system", "rogue-gl-system")
    rogue_case("gl-driver", "extra", "rogue-gl-extra-installation")


@case("2 dependencies")
def unused_branch():
    c = real_case("unused-branch-ignored", "unverified extension on a branch no extension point names")
    c.preinstall("flathub", FDO, alone=True)
    c.remote("rogue", "rogue", None)
    c.preinstall("rogue", ROGUE_REFS["gl-driver-unused-branch"], alone=True)
    c.check("accepted: Flatpak would not mount it", c.install(repo="app-fdo").installed)


@case("2 dependencies")
def unmaintained():
    for scope in ("user", "system", "extra"):
        c = real_case(f"unmaintained-{scope}", f"unmaintained extension directory ({scope})",
                      extra_installation=scope == "extra")
        c.preinstall("flathub", FDO, alone=True)
        write(f"{getattr(c, scope)}/extension/org.freedesktop.Platform.GL.stray/x86_64/1.4/x", "x")
        before = c.snapshot()
        out = c.install(repo="app-fdo")
        refused(c, out, "org.freedesktop.Platform.GL.stray", "unmaintained")
        c.restored(before)


@case("2 dependencies")
def unrecognized():
    for repo, named in (("odd-key", "future-key"), ("odd-group", "Future Group"),
                        ("odd-condition", "have-future-hardware")):
        c = Case(f"unrecognized-{repo[4:]}", f"app metadata with an {repo.replace('-', ' ')}")
        before = c.snapshot()
        out = c.install(repo=repo)
        refused(c, out, named)
        c.restored(before)


@case("2 dependencies")
def unreadable_installation():
    for how, title in (("broken-repo", "repository replaced by a file"), ("no-permission", "runtime directory mode 000")):
        c = real_case(f"unreadable-installation-{how}", f"extra installation with an unverified driver, {title}",
                      extra_installation=True)
        c.remote("flathub", "flathub", "flat", scope="extra")
        c.preinstall("flathub", FDO, GLDEF, scope="extra", alone=True)
        c.remote("rogue", "rogue", None, scope="extra")
        c.preinstall("rogue", ROGUE_REFS["gl-driver"], scope="extra", alone=True)
        if how == "broken-repo":
            os.rename(f"{c.extra}/repo", f"{c.d}/repo.moved")
            write(f"{c.extra}/repo", "not a repository")
        else:
            os.chmod(f"{c.extra}/runtime", 0)
        before = c.snapshot()
        out = c.install(repo="app-fdo")
        if how == "no-permission":
            os.chmod(f"{c.extra}/runtime", 0o755)
        # The proof reported these as untrusted_dependency; the backend says the check itself failed.
        c.check("refused as dependency_check_failed", out.error == "dependency_check_failed")
        c.check("no objects downloaded", not c.downloaded())
        c.restored(before)


@case("2 dependencies")
def hidden_driver():
    """The runtime is fine; only the unverified driver sits in the damaged installation."""
    for how, path, mode in (("broken-repo", "repo", None), ("runtime-dir-000", "runtime", 0),
                            ("root-000", "", 0), ("name-dir-000", "runtime/org.freedesktop.Platform.GL.rogue", 0)):
        c = real_case(f"hidden-driver-{how}", f"unverified driver in an extra installation, {how}", extra_installation=True)
        c.preinstall("flathub", FDO, alone=True)
        c.remote("rogue", "rogue", None, scope="extra")
        c.preinstall("rogue", ROGUE_REFS["gl-driver"], scope="extra", alone=True)
        target = os.path.normpath(f"{c.extra}/{path}")
        if mode is None:
            os.rename(target, f"{c.d}/repo.moved")
            write(target, "not a repository")
        else:
            os.chmod(target, mode)
        before = c.snapshot()
        out = c.install(repo="app-fdo")
        if mode is not None:
            os.chmod(target, 0o755)
        c.check("refused as dependency_check_failed", out.error == "dependency_check_failed")
        c.check("no objects downloaded", not c.downloaded())
        c.restored(before)


@case("2 dependencies")
def mirrors_and_beta():
    for remote, repo in (("flathub-beta", "beta"), ("my-mirror", "mirror")):
        c = Case(f"installed-from-{remote}", f"runtime installed from {remote} (same key as Flathub)")
        c.remote(remote, repo, "flat")
        c.preinstall(remote, RT)
        before = c.snapshot()
        out = c.install()
        refused(c, out, RT, remote)
        c.restored(before)
        c = Case(f"offered-by-{remote}", f"runtime offered only by {remote}")
        c.remote(remote, repo, "flat")
        before = c.snapshot()
        out = c.install(consent=False)
        refused(c, out, RT, remote)
        c.restored(before)
