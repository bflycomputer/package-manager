"""Extra-data sources read from signed commits. Loaded by harness.py."""


@case("A: extra data")
def extra_real_openh264():
    if not DATA:
        return
    c = Case("extra-real-openh264", "the sources in the real signed openh264 commit (data only)")
    for name in os.listdir(f"{DATA}/extra"):
        shutil.copy(f"{DATA}/extra/{name}", f"{c.d}/{name}")
    shutil.copy(f"{DATA}/flathub.gpg", f"{c.d}/flathub.gpg")
    out = unit(c, "flatpakref::extra_data::tests::reads_the_real_openh264_sources", POND_PM_COMMITS_DIR=c.d)
    said = [l.split()[1:] for l in out if l.startswith("SOURCE ")]
    for line in said:
        print("   ", " ".join(line))
    host = "http://ciscobinary.openh264.org/"
    want = [("libopenh264-2.0.0-linux64.5.so.bz2", "592986", "126933c9"),
            ("libopenh264-2.1.1-linux64.6.so.bz2", "608556", "6d4f42c9")]
    c.check("signed by Flathub; the two sources match the metadata",
            [(n, size, sha[:8]) for n, size, sha, _ in said] == want and all(u == host + n for n, _, _, u in said))


@case("lib: extra data")
def signed_sources():
    for label, sources, sign in (("agreeing", None, True), ("mismatch", (("one.bin", FIRST),), True), ("unsigned", None, False)):
        c = extra_case(f"signed-sources-{label}", f"the signed list of a commit: {label}")
        repo = f"{T}/www/two"
        if sources:
            recommit(repo, sources, two_sources())
        commit = open(f"{repo}/refs/heads/{EXTRA}").read().strip()
        if not sign:
            os.unlink(f"{repo}/objects/{commit[:2]}/{commit[2:]}.commitmeta")
        write(f"{c.d}/metadata", two_sources())
        lines = unit(c, "flatpakref::extra_data::tests::lists_sources_from_environment",
                     POND_PM_SOURCE_URL=url("two"), POND_PM_KEYRING=f"{T}/right.pub", POND_PM_REF=EXTRA,
                     POND_PM_COMMIT=commit, POND_PM_METADATA=f"{c.d}/metadata")
        if label == "agreeing":
            c.check("both sources are listed", [l.split()[0] for l in told(lines, "SOURCE")] == ["one.bin", "two.bin"])
        else:
            c.check("refused", told(lines, "REFUSE") and not told(lines, "SOURCE"))
