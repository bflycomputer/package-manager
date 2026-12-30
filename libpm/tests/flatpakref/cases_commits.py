"""Real signed Flathub commits against the offline signature rule. Loaded by harness.py."""


@case("2 dependencies")
def real_flathub_commits():
    if not DATA:
        return
    c = Case("real-flathub-commits", "real signed Flathub commits satisfy the offline rule (data only)")
    for name in os.listdir(f"{DATA}/commits"):
        shutil.copy(f"{DATA}/commits/{name}", f"{c.d}/{name}")
    for name in ("commits.txt", "flathub.gpg"):
        shutil.copy(f"{DATA}/{name}", f"{c.d}/{name}")
    out = unit(c, "flatpakref::trust::tests::accepts_real_signed_flathub_commits", POND_PM_COMMITS_DIR=c.d)
    for line in open(f"{DATA}/commits.txt"):
        ref, digest = line.split()
        same = hashlib.sha256(open(f"{c.d}/{digest}.commit", "rb").read()).hexdigest() == digest
        c.check(f"{ref}: signed by Flathub and bound to the ref", same and f"ACCEPTED {ref}" in out)
