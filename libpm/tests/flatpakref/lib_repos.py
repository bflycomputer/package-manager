"""Signed test repositories, built from real Flathub metadata. Loaded by harness.py."""


def real_metadata():
    parts = re.split(r"(?m)^=== (\S+)\n", open(f"{HERE}/flathub-metadata.txt").read())
    return dict(zip(parts[1::2], parts[2::2]))


REAL = {}

FDO = "runtime/org.freedesktop.Platform/x86_64/25.08"

GNOME = "runtime/org.gnome.Platform/x86_64/49"

KDE = "runtime/org.kde.Platform/x86_64/6.9"

KDE_ODD = {v: f"runtime/org.kde.Platform/x86_64/{v}" for v in ("5.10", "6.11", "6.12")}

P = "runtime/org.freedesktop.Platform."

GLDEF = P + "GL.default/x86_64/25.08"

# Real refs an ordinary desktop has; published to the Flathub stand-in with their real metadata.
ORDINARY = [FDO, GNOME, KDE, GLDEF, P + "GL.default/x86_64/25.08-extra", P + "codecs-extra/x86_64/25.08-extra",
            P + "Locale/x86_64/25.08", P + "openh264/x86_64/2.5.1", P + "VAAPI.Intel/x86_64/25.08",
            "runtime/org.gtk.Gtk3theme.Breeze/x86_64/3.22", "runtime/org.gnome.Platform.Locale/x86_64/49",
            "runtime/org.kde.Platform.Locale/x86_64/6.9", *KDE_ODD.values()]


def publish(repo, ref, metadata, key, payload=0, apply_extra=False, small=0):
    """Publish one ref into repo directory `repo`, signed with `key`. Summary is not updated."""
    kind, _, _, branch = ref.split("/")
    SERIAL[0] += 1
    d = f"{T}/build/{SERIAL[0]}"
    write(f"{d}/metadata", metadata)
    sub = "usr" if "[Runtime]" in metadata and "[ExtensionOf]" not in metadata else "files"
    write(f"{d}/{sub}/version", f"{key} {SERIAL[0]}\n")
    os.makedirs(f"{d}/files", exist_ok=True)
    # Flatpak mounts extensions on directories that the app or runtime ships.
    for directory in re.findall(r"(?m)^directory\s*=\s*(\S+)", metadata):
        os.makedirs(f"{d}/{sub}/{directory}", exist_ok=True)
    if kind == "app":
        os.makedirs(f"{d}/files/bin")
        shutil.copy(os.environ["HELLO"], f"{d}/files/bin/hello")
        os.makedirs(f"{d}/export", exist_ok=True)
    if apply_extra:
        os.makedirs(f"{d}/files/bin", exist_ok=True)
        shutil.copy(os.environ["APPLY_EXTRA"], f"{d}/files/bin/apply_extra")
    if payload:  # named to be fetched after the small files
        open(f"{d}/files/zpayload", "wb").write(os.urandom(payload))
    for n in range(small):  # small enough that a stalled server still delivers them
        open(f"{d}/files/small{n}", "wb").write(os.urandom(512 * 1024))
    flags = [] if kind == "app" else ["--runtime", f"--files={sub}"]
    run("flatpak", "build-export", *flags, f"--gpg-sign={key}@invalid", f"--gpg-homedir={T}/gpg",
        "--no-update-summary", repo, d, branch)
    shutil.rmtree(d)


def summary(repo, key):
    run("flatpak", "build-update-repo", f"--gpg-sign={key}@invalid", f"--gpg-homedir={T}/gpg", repo)


def app_meta(runtime, extra=""):
    short = runtime.split("/", 1)[1]
    return (f"[Application]\nname={APPID}\nruntime={short}\nsdk={short}\ncommand=hello\n\n"
            "[Context]\nshared=network;\nfilesystems=xdg-download;\n\n"
            f"[Extension {APPID}.Locale]\ndirectory=loc\nautodelete=true\n" + extra)


def rt_meta(extra=""):
    return ("[Runtime]\nname=org.t.Platform\nruntime=org.t.Platform/x86_64/1\nsdk=org.t.Platform/x86_64/1\n\n"
            "[Extension org.t.Platform.Locale]\ndirectory=share/loc\nautodelete=true\n\n"
            "[Extension org.t.Platform.GL]\ndirectory=lib/GL\nsubdirectories=true\nno-autodownload=true\nversion=1\n" + extra)


def ext_meta(ref, of):
    return f"[Runtime]\nname={ref.split('/')[1]}\n\n[ExtensionOf]\nref={of}\n"


APPLOC = f"runtime/{APPID}.Locale/x86_64/stable"

RTLOC = "runtime/org.t.Platform.Locale/x86_64/1"

GLX = "runtime/org.t.Platform.GL.rogue/x86_64/1"

ROGUE_REFS = {
    "gl-driver": P + "GL.rogue/x86_64/1.4",
    "gl-driver-extra-branch": P + "GL.rogue/x86_64/25.08-extra",
    "gl-driver-unused-branch": P + "GL.rogue/x86_64/9.9",
    "stale-nvidia": P + "GL.nvidia-100-00/x86_64/1.4",
    "codecs": P + "codecs-extra/x86_64/25.08-extra",
    "locale": P + "Locale/x86_64/25.08",
    "gtk-theme": "runtime/org.gtk.Gtk3theme.Rogue/x86_64/3.22",
    "extension-of-extension": P + "GL.default.Sub/x86_64/25.08",
    # Under the points carrying each of the three KDE exceptions.
    "kde-platform-theme": "runtime/org.kde.PlatformTheme.Rogue/x86_64/5.10",
    "kde-wayland-decoration": "runtime/org.inqlude.WaylandDecoration.Rogue/x86_64/6.11",
    "kde-sdk-docs": "runtime/org.kde.Sdk.Docs/x86_64/1",
}

# An app point for each exception; `bundle` only occurs on an SDK point in real metadata.
EXCEPTIONS = {"bundle": "bundle=true\n", "todo": "//TODO=words\n", "gnome": "download-if=on-gnome-platform\n"}


def repositories(m):
    REAL.update(real_metadata())
    for repo in ("app", "full"):
        publish(f"{m}/{repo}", APP, app_meta(RT), "right", payload=6 * 1024 * 1024)
        publish(f"{m}/{repo}", APPLOC, ext_meta(APPLOC, APP), "right")
    for repo, key in (("full", "right"), ("flathub", "flat"), ("rogue", "wrong")):
        publish(f"{m}/{repo}", RT, rt_meta(), key)
        publish(f"{m}/{repo}", RTLOC, ext_meta(RTLOC, RT), key)
    publish(f"{m}/rogue", GLX, ext_meta(GLX, RT), "wrong")
    for ref in ORDINARY:
        # Extra Data (openh264) is fetched from a third-party host, which the sandbox cannot reach.
        meta = re.sub(r"(?ms)^\[Extra Data\].*?(?=^\[|\Z)", "", REAL[ref])
        if ref == GLDEF:  # synthetic addition: an extension point on an extension
            meta += "\n[Extension org.freedesktop.Platform.GL.default.Sub]\ndirectory=sub\n"
        publish(f"{m}/flathub", ref, meta, "flat")
    for ref in [*ROGUE_REFS.values(), f"runtime/{APPID}.Plugin.Rogue/x86_64/stable"]:
        publish(f"{m}/rogue", ref, ext_meta(ref, FDO), "wrong")
    plugin = f"\n[Extension {APPID}.Plugin]\ndirectory=p\nsubdirectories=true\nno-autodownload=true\n"
    apps = {"app-fdo": FDO, "app-gnome": GNOME, "app-kde": KDE, **{f"app-kde{v}": r for v, r in KDE_ODD.items()}}
    for repo, runtime in apps.items():
        publish(f"{m}/{repo}", APP, app_meta(runtime), "right", payload=2 * 1024 * 1024)
    sdk_docs = "\n[Extension org.kde.Sdk.Docs]\ndirectory=docs\nbundle=true\nno-autodownload=true\nversion=1\n"
    extras = {
        "odd-key": plugin + "future-key=1\n",
        "odd-group": "\n[Future Group]\nx=1\n",
        "odd-condition": plugin + "download-if=have-future-hardware\n",
        "kde-docs": sdk_docs,
        **{f"exception-{k}": plugin + v for k, v in EXCEPTIONS.items()},
    }
    for repo, extra in extras.items():
        publish(f"{m}/{repo}", APP, app_meta(RT, extra), "right")
    for repo in ("app", "full", *apps, *extras):
        summary(f"{m}/{repo}", "right")
    summary(f"{m}/flathub", "flat")
    summary(f"{m}/rogue", "wrong")
    # A mirror and a beta repo serve content signed with the same key as Flathub.
    for copy in ("mirror", "beta"):
        shutil.copytree(f"{m}/flathub", f"{m}/{copy}")


SETUP.append(repositories)


# ---------------------------------------------------------------- item 2: every dependency accounted for
def real_case(name, title, **kw):
    c = Case(name, title, **kw)
    c.remote("flathub", "flathub", "flat")
    return c
