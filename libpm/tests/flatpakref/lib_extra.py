"""Extensions with extra data. Loaded by harness.py."""

EXTRA = f"runtime/{APPID}.Extra/x86_64/stable"

EXTRA_POINT = f"\n[Extension {APPID}.Extra]\ndirectory=extra\nautodelete=true\n"


# ---------------------------------------------------------------- extra data
FIRST, SECOND = b"first source\n", b"second source, longer\n"


def source(name, data, suffix=""):
    return (f"name{suffix}={name}\nchecksum{suffix}={hashlib.sha256(data).hexdigest()}\nsize{suffix}={len(data)}\n"
            f"uri{suffix}=https://repo.test/{name}\n")


def two_sources(second=None, more=""):
    # Flatpak wants a runtime key even with NoRuntime, as the real openh264 metadata has.
    return (f"[Runtime]\nname={APPID}.Extra\nruntime=org.t.Platform/x86_64/1\n\n[ExtensionOf]\nref={APP}\n\n[Extra Data]\n"
            + source("one.bin", FIRST) + (source("two.bin", SECOND, "_1") if second is None else second)
            + "NoRuntime=true\n" + more)


def publish_extra(repo, metadata):
    publish(repo, APP, app_meta(RT, EXTRA_POINT), "right")
    publish(repo, EXTRA, metadata, "right", apply_extra=True)
    summary(repo, "right")


def extra_case(name, title, metadata=None, files=(("one.bin", FIRST), ("two.bin", SECOND))):
    c = Case(name, title)
    publish_extra(f"{T}/www/two", metadata or two_sources())
    for file, data in files:
        open(f"{T}/www/{file}", "wb").write(data)
    return c


def recommit(repo, sources, metadata):
    """Commits EXTRA again, signed, with a list of sources that need not match its metadata."""
    variant = ", ".join(
        f"(b'{n}', uint64 {int.from_bytes(len(d).to_bytes(8, 'big'), 'little')}, uint64 0, "
        f"[byte {', '.join(hex(b) for b in hashlib.sha256(d).digest())}], 'https://repo.test/{n}')"
        for n, d in sources)
    listing = [f"--add-metadata=xa.extra-data-sources=[{variant}]"] if sources else []
    run("ostree", f"--repo={repo}", "commit", f"--branch={EXTRA}", f"--tree=ref={EXTRA}",
        f"--add-metadata-string=xa.metadata={metadata}", *listing,
        f"--gpg-sign={FPR['right']}", f"--gpg-homedir={T}/gpg")
    summary(repo, "right")


# ---------------------------------------------------------------- helpers shared by case files
def answer(c, decide="confirm"):
    """Runs an install up to the plan, notes what was fetched by then, and answers it."""
    if os.path.exists(f"{T}/requests.log"):
        os.unlink(f"{T}/requests.log")
    proc = Proc(c, c.file("two"))
    early, plan = [], None
    while event := proc.next():
        if event["event"] == "flathub_consent_required":
            proc.send("allow_flathub")
        if event["event"] == "plan":
            time.sleep(1)
            plan, early = event, requested()
            proc.send(decide)
    out = proc.finish()
    c.show(out)
    return out, plan, early


def applied(c):
    path = f"{c.user}/runtime/{APPID}.Extra/x86_64/stable/active/files/extra/applied"
    return open(path, "rb").read() if os.path.exists(path) else None


def listed(plan):
    return {o["ref"]: [(s["name"], s["url"], s["size"], s["sha256"]) for s in o["extra_data"]]
            for o in (plan or {}).get("operations", []) if o["extra_data"]}
