"""Inspect: bad files, the version key, root, a pristine user. Loaded by harness.py."""


@case("new: parsing")
def inspect_parsing():
    c = Case("parsing", "bad files get a specific code from inspect; nothing is requested or changed")
    good, bad = bad_files()
    before = c.snapshot()
    if os.path.exists(f"{T}/requests.log"):
        os.unlink(f"{T}/requests.log")
    for label, (text, code) in bad.items():
        said = c.pm("inspect", c.file(text=text)).error
        c.check(f"{label}: {code} (said {said})", said == code)
    os.mkfifo(f"{c.d}/fifo")
    for label, path in (("FIFO", f"{c.d}/fifo"), ("directory", c.d), ("missing file", f"{c.d}/absent")):
        c.check(f"{label}: file_unreadable", c.pm("inspect", path).error == "file_unreadable")
    seen = c.pm("inspect", c.file(text=good)).final
    c.check("inspect reports the file", (seen.get("app_id"), seen.get("branch"), seen.get("url"), seen.get("key_fingerprint"),
            seen.get("sha256"), seen.get("installed"), seen.get("publisher_verified"), seen.get("in_catalog"))
            == (APPID, "stable", url("app"), FPR["right"], hashlib.sha256(good.encode()).hexdigest(), False, False, False))
    catalog = json.load(open(f"{HERE}/../../../catalog.json"))
    listed = next(a["package_source"]["package"] for a in catalog if a["package_source"]["manager"] == "flatpak")
    c.check("inspect flags a catalog app", c.pm("inspect", c.file(text=good.replace(APPID, listed))).final.get("in_catalog") is True)
    c.check("no network request", not requests())
    c.check("nothing changed", c.snapshot() == before)


@case("new: protocol")
def root_refused():
    c = Case("root", "run as root")
    path = c.file()
    p = run("unshare", "-r", PM, "flatpakref", "inspect", path, env=c.env, check=False)
    c.check("root_refused", json.loads(p.stdout)["code"] == "root_refused" and p.returncode == 1)


@case("new: protocol")
def inspect_pristine():
    c = Case("inspect-pristine", "inspect for a user with no Flatpak data")
    path = c.file()
    shutil.rmtree(c.user, ignore_errors=True)
    c.check("inspect succeeds", c.pm("inspect", path).final.get("app_id") == APPID)
    c.check("inspect creates no Flatpak or state data",
            not os.path.exists(c.user) and not os.path.exists(f"{c.d}/data/pond-pm"))


@case("review: 7 version")
def version():
    c = Case("version", "only an absent Version or 1 is accepted")
    good = reffile("app", "right")
    for text, code in (("", None), ("Version=1\n", None), ("Version=2\n", "unsupported_version"),
                       ("Version=1.0\n", "unsupported_version"), ("Version=\n", "unsupported_version")):
        said = c.pm("inspect", c.file(text=good + text)).error
        c.check(f"{text.strip() or 'no Version'}: {code or 'accepted'} (said {said})", said == code)
