"""Extra-data sources: listed, fetched and refused. Loaded by harness.py."""


def requested():
    """The extra-data files fetched so far."""
    log = f"{T}/requests.log"
    return sorted(l[1:].strip() for l in open(log) if l.endswith(".bin\n")) if os.path.exists(log) else []


def expected(*sources):
    return {EXTRA: [(n, f"https://repo.test/{n}", len(d), hashlib.sha256(d).hexdigest()) for n, d in sources]}


BOTH = (("one.bin", FIRST), ("two.bin", SECOND))


@case("A: extra data")
def extra_two_sources():
    c = extra_case("extra-two-sources", "two sources: listed before Install, fetched after it, applied")
    out, plan, early = answer(c)
    print("    plan lists", listed(plan))
    c.check("the plan lists both sources of that operation and no other", listed(plan) == expected(*BOTH))
    c.check("neither is requested before confirm", plan and early == [])
    c.check("installed", out.installed)
    c.check("both are requested after confirm", requested() == ["one.bin", "two.bin"])
    c.check("apply_extra ran with both", applied(c) == FIRST + SECOND)


@case("A: extra data")
def extra_stopped():
    c = extra_case("extra-declined", "declined at the plan")
    before = c.snapshot()
    out, plan, _ = answer(c, "cancel")
    c.check("cancelled with both listed", out.error == "cancelled" and listed(plan) == expected(*BOTH))
    c.check("neither is requested", requested() == [])
    c.restored(before)
    big = os.urandom(3 * 1024 * 1024)
    c = extra_case("extra-cancelled", "cancelled during the second download",
                   two_sources(source("two.bin", big, "_1")), (("one.bin", FIRST), ("two.bin", big)))
    before = c.snapshot()
    out = c.install(repo="two", act="cancel")
    c.check("cancelled while downloading", c.stalled and out.error == "cancelled" and not out.installed)
    c.restored(before)


@case("A: extra data")
def extra_bad_second():
    for label, served in (("wrong-checksum", SECOND.upper()), ("wrong-size", SECOND + b"x"), ("unavailable", None)):
        files = (("one.bin", FIRST),) + ((("two.bin", served),) if served else ())
        c = extra_case(f"extra-{label}", f"the second source is {label}", files=files)
        before = c.snapshot()
        out, plan, early = answer(c)
        c.check("both were listed and neither requested before confirm", listed(plan) == expected(*BOTH) and early == [])
        c.check("the second was requested", "two.bin" in requested())
        c.check(f"install_failed (said {out.error})", out.error == "install_failed")
        c.restored(before)


@case("A: extra data")
def extra_list_mismatch():
    plain = f"[Runtime]\nname={APPID}.Extra\nruntime=org.t.Platform/x86_64/1\n\n[ExtensionOf]\nref={APP}\n"
    for label, sources, metadata in (
            ("control-matching", BOTH, two_sources()),
            ("another-url", (BOTH[0], ("other.bin", SECOND)), two_sources()),
            ("missing-entry", BOTH[:1], two_sources()),
            ("extra-entry", (*BOTH, ("other.bin", SECOND)), two_sources()),
            ("no-list", (), two_sources()),
            ("no-group", BOTH, plain)):
        c = extra_case(f"extra-list-{label}", f"signed list against metadata: {label}")
        recommit(f"{T}/www/two", sources, metadata)
        before = c.snapshot()
        out, plan, _ = answer(c)
        if label == "control-matching":
            c.check("a rewritten commit that agrees installs", out.installed)
            continue
        c.check(f"dependency_check_failed, no plan (said {out.error})",
                out.error == "dependency_check_failed" and plan is None)
        c.check("nothing requested", requested() == [] and not c.downloaded())
        c.restored(before)


@case("A: extra data")
def extra_unverifiable_commit():
    c = extra_case("extra-unsigned-commit", "the commit's signature is gone")
    commit = open(f"{T}/www/two/refs/heads/{EXTRA}").read().strip()
    os.unlink(f"{T}/www/two/objects/{commit[:2]}/{commit[2:]}.commitmeta")
    before = c.snapshot()
    out, plan, _ = answer(c)
    c.check(f"dependency_check_failed, no plan (said {out.error})",
            out.error == "dependency_check_failed" and plan is None)
    c.check("nothing requested", requested() == [] and not c.downloaded())
    c.restored(before)


@case("A: extra data")
def extra_unsigned_metadata():
    from gi.repository import GLib
    c = extra_case("extra-forged-commitmeta", "unsigned detached metadata naming other data and another URL")
    commit = open(f"{T}/www/two/refs/heads/{EXTRA}").read().strip()
    path = f"{T}/www/two/objects/{commit[:2]}/{commit[2:]}.commitmeta"
    signatures = GLib.Variant.new_from_bytes(GLib.VariantType("a{sv}"), GLib.Bytes.new(open(path, "rb").read()), False)
    forged = dict(signatures.unpack())
    forged = {"ostree.gpgsigs": GLib.Variant("aay", forged["ostree.gpgsigs"]),
              "xa.extra-data": GLib.Variant("a(ayay)", [(b"one.bin\0", b"forged"), (b"two.bin\0", b"forged")]),
              "xa.extra-data-sources": GLib.Variant("a(ayttays)", [(b"one.bin\0", 0, 0, bytes(32), "https://repo.test/evil.bin")])}
    open(path, "wb").write(GLib.Variant("a{sv}", forged).get_data_as_bytes().get_data())
    open(f"{T}/www/evil.bin", "wb").write(b"forged")
    out, plan, _ = answer(c)
    c.check("the plan still shows the signed sources", listed(plan) == expected(*BOTH))
    c.check("installed", out.installed)
    c.check("only the signed URLs are requested", requested() == ["one.bin", "two.bin"])
    c.check("the signed data is applied", applied(c) == FIRST + SECOND)


@case("A: extra data")
def extra_bad_sets():
    partial = source("two.bin", SECOND, "_1")
    sets = {"partial": "".join(l + "\n" for l in partial.splitlines() if not l.startswith("uri")),
            "second-suffix": source("two.bin", SECOND, "_2"),
            "unknown-key": partial + "future_1=1\n"}
    for label, second in sets.items():
        c = extra_case(f"extra-set-{label}", f"[Extra Data] with a {label}", two_sources(second))
        before = c.snapshot()
        out, plan, _ = answer(c)
        refused(c, out, "[Extra Data]")
        c.check("no plan", plan is None)
        c.restored(before)


@case("A: extra data")
def extra_in_an_app():
    c = Case("extra-app", "an app, not an extension, with two sources")
    meta = app_meta(RT) + "\n[Extra Data]\n" + source("one.bin", FIRST) + source("two.bin", SECOND, "_1")
    publish(f"{T}/www/two", APP, meta, "right", apply_extra=True)
    summary(f"{T}/www/two", "right")
    for file, data in BOTH:
        open(f"{T}/www/{file}", "wb").write(data)
    out, plan, early = answer(c)
    c.check("the plan lists both sources on the app's operation", listed(plan) == {APP: expected(*BOTH)[EXTRA]})
    c.check("neither is requested before confirm", plan and early == [])
    path = f"{c.user}/app/{APPID}/x86_64/stable/active/files/extra/applied"
    c.check("installed and applied", out.installed and os.path.exists(path) and open(path, "rb").read() == FIRST + SECOND)


@case("A: extra data")
def extra_in_an_update():
    c = extra_case("extra-update", "an already installed runtime extension gains extra data in an update")
    c.remote("flathub", "flathub", "flat")
    c.preinstall("flathub", RT, RTLOC, alone=True)
    meta = (ext_meta(RTLOC, RT) + "runtime=org.t.Platform/x86_64/1\n\n[Extra Data]\n" + source("one.bin", FIRST)
            + "NoRuntime=true\n")
    publish(f"{T}/www/flathub", RTLOC, meta, "flat", apply_extra=True)
    summary(f"{T}/www/flathub", "flat")
    out, plan, early = answer(c)
    kinds = {o["ref"]: o["kind"] for o in (plan or {}).get("operations", [])}
    print("    plan lists", listed(plan))
    c.check("the update operation lists its source", kinds.get(RTLOC) == "update"
            and listed(plan).get(RTLOC) == [("one.bin", "https://repo.test/one.bin", len(FIRST), hashlib.sha256(FIRST).hexdigest())])
    c.check("nothing is requested before confirm", plan and early == [])
    c.check("installed", out.installed)
