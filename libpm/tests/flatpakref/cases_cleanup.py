"""Cleanup after failures, and updates listed before Install. Loaded by harness.py."""


# ---------------------------------------------------------------- item 1: cleanup
def staged(c):
    """Waits for the small files of a stalled download to be on disk, not yet committed."""
    for _ in range(200):
        sizes = [os.lstat(f"{b}/{n}").st_size for b, _, names in os.walk(f"{c.user}/repo/tmp") for n in names]
        if sizes.count(512 * 1024) >= 3:
            return True
        time.sleep(0.05)
    return False


def interrupted(c, kind, reports):
    """One failed run of `kind`, followed for a killed run by the next run's sweep."""
    kw, dead, arrived = {}, [], []
    if kind == "resolve":
        kw["key"] = "wrong"
    elif kind in ("decline", "cancel-ready"):
        kw["act"] = kind
    else:
        def act(p):
            arrived.append(staged(c))
            if kind == "pull":
                stop_server()
                dead.append(1)
            elif kind == "sigkill":
                p.kill()

        kw["on_middownload"] = act
        if kind == "cancel":
            kw["act"] = kind
    out = c.install(**kw)
    if dead:
        start_server()
    ok = not out.installed
    if kind in ("cancel", "pull", "sigkill"):
        ok &= c.stalled and arrived == [True]
    if kind == "sigkill":
        ok &= out.code == -9
        # Any later run sweeps first; this one is cancelled at once.
        proc = Proc(c, c.file())
        proc.p.stdin.close()
        out = proc.finish()
    reports.append(out)
    return ok


ROUNDS = 6
for kind, title in (("resolve", "resolution failure"), ("decline", "declined at the plan"),
                    ("cancel-ready", "cancelled right after confirming"), ("cancel", "cancelled mid-download"),
                    ("pull", "server dies mid-download"), ("sigkill", "SIGKILL mid-download, then the next run")):
    def bounded(kind=kind, title=title):
        c = Case(f"bounded-{kind}", f"{title}, {ROUNDS} times, a new 6 MiB app commit each time")
        before, sizes, happened = c.snapshot(), [], True
        reports = []
        for _ in range(ROUNDS):
            publish(f"{T}/www/app", APP, app_meta(RT), "right", payload=6 * 1024 * 1024, small=3)
            summary(f"{T}/www/app", "right")
            happened &= interrupted(c, kind, reports)
            sizes.append(c.size())
        c.check("each run was interrupted and the app is not installed", happened)
        print("  (files, bytes) after each run:", sizes)
        # Nothing is uninstalled, so a run that got as far as installing leaves that behind.
        left = newly_installed(c, before)
        kept = {RT, RTLOC, APPLOC} if kind in ("cancel", "pull", "sigkill") else set()
        if kind == "cancel-ready":  # the cancel races the first install
            kept = left & {RT, RTLOC, APPLOC}
        if kept:
            c.check(f"only the first run's runtimes are left {sorted(left)}", left == kept)
            added = {k.split('"')[1] for k in c.snapshot() if k.startswith("config [remote") and k not in before}
            c.check("with just the remotes they use", all(r == "flathub" or r.startswith("pond-") for r in added)
                    and len(added) <= 2)
            c.check("and reported", kept <= {r for out in reports for r in reported(out)[0]})
        else:
            c.restored(before)
        c.check("leftovers do not accumulate (run 6 is no larger than run 2, within 64 KiB)",
                sizes[-1][0] <= sizes[1][0] and sizes[-1][1] <= sizes[1][1] + 65536)
        c.check("retry installs", c.install().installed)
        if kept:
            c.check("no staged download remains",
                    not any(n for b, _, n in os.walk(f"{c.user}/repo/tmp") if "staging-" in b))
    ALL.append(("1 cleanup", bounded))


GLDEF_T = "runtime/org.t.Platform.GL.default/x86_64/1"


def outdated(c):
    """Runtime, locale and a GL extension installed from Flathub, all with newer commits published."""
    c.remote("flathub", "flathub", "flat")
    publish(f"{T}/www/flathub", GLDEF_T, ext_meta(GLDEF_T, RT), "flat")
    summary(f"{T}/www/flathub", "flat")
    c.preinstall("flathub", RT, RTLOC, GLDEF_T)
    for ref, meta in ((RT, rt_meta()), (RTLOC, ext_meta(RTLOC, RT)), (GLDEF_T, ext_meta(GLDEF_T, RT))):
        publish(f"{T}/www/flathub", ref, meta, "flat")
    summary(f"{T}/www/flathub", "flat")


def planned_updates(out):
    plan = out.event("plan")
    return {o["ref"] for o in plan["operations"] if o["kind"] == "update"} if plan else set()


@case("1 cleanup")
def plan_lists_every_update():
    c = Case("plan-lists-every-update", "every ref that an install updates is in the plan shown before Install")
    outdated(c)
    before = c.snapshot()
    declined = c.install(act="decline")
    c.restored(before, "after decline: ")
    out = c.install()
    after = c.snapshot()
    changed = {r for r, commit in commits_of(before).items() if commits_of(after).get(r) != commit}
    print("  refs that changed:", sorted(changed))
    c.check("installed", out.installed)
    c.check("at least one existing ref was updated", changed)
    c.check("every changed ref was listed as an update before Install", changed <= planned_updates(declined))


@case("1 cleanup")
def cancel_after_update():
    c = Case("cancel-after-runtime-update", "cancel during the app download after installed refs were updated")
    outdated(c)
    before = c.snapshot()
    out = c.install(act="cancel")
    after = c.snapshot()
    changed = {r for r, commit in commits_of(before).items() if commits_of(after).get(r) != commit}
    print("  updated refs that remain after cancel:", sorted(changed))
    c.check("cancelled mid-download", c.stalled and out.error == "cancelled")
    c.check("every remaining update was listed in the plan", changed <= planned_updates(out))
    kept_and_reported(c, before, out, [APPLOC])


@case("1 cleanup")
def cancel_stalled():
    c = Case("cancel-stalled", "cancel must finish while the server is still stalled")
    publish(f"{T}/www/app", APP, app_meta(RT), "right", payload=6 * 1024 * 1024, small=3)
    summary(f"{T}/www/app", "right")
    sent = []
    with socket.create_server(("127.0.0.1", 0)) as listener, socket.create_connection(listener.getsockname()) as client:
        peer, _ = listener.accept()
        with peer:
            peer.settimeout(2)
            out = c.install(act="cancel", pass_fds=(client.fileno(),),
                            on_middownload=lambda p: sent.append(time.monotonic()))
            client.sendall(b"ok")
            c.check("the caller's TCP connection survives", peer.recv(2) == b"ok")
    elapsed = time.monotonic() - sent[0] if sent else float("inf")
    c.check(f"cancelled within five seconds ({elapsed:.2f}s)", out.error == "cancelled" and elapsed < 5)
    c.check("retry installs", c.install().installed)
