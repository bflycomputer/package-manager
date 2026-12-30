"""Repositories for the dependency-rule cases. Loaded by harness.py."""


OTHER = "runtime/org.t.Other/x86_64/1"

# (repository, metadata appended to the app). Every group here has a fixed set of keys.
ODD_GROUPS = {
    "context": "\n[Context]\nfuture-key=1\n",
    "build": "\n[Build]\nfuture-key=1\n",
    "dconf": "\n[X-DConf]\nfuture-key=1\n",
    "usb": "\n[USB Devices]\nfuture-key=1\n",
}

FREE_GROUPS = ("\n[Environment]\nANY_NAME=1\n\n[Session Bus Policy]\norg.example.Any=talk\n"
               "\n[System Bus Policy]\norg.example.Other=talk\n\n[Policy Tracker3]\ndbus:org.example.Any=tracker:pictures;\n"
               "\n[Build]\nbuilt-extensions=org.t.Hello.Debug;\n\n[X-DConf]\nmigrate-path=/org/t/\n"
               "\n[USB Devices]\nenumerable-devices=all;\n")


def extra_meta(no_runtime=False, odd="", own=False):
    data = b"extra data\n"
    first, second = ("org.t.Other", "org.t.Platform") if own else (None, "org.t.Other")
    return (f"[Runtime]\nname={APPID}.Extra\n" + (f"runtime={first}/x86_64/1\n" if first else "")
            + f"\n[ExtensionOf]\nref={APP}\nruntime={second}/x86_64/1\n\n"
            f"[Extra Data]\nname=extra.bin\nchecksum={hashlib.sha256(data).hexdigest()}\nsize={len(data)}\n"
            f"uri=https://repo.test/extra.bin\n" + ("NoRuntime=true\n" if no_runtime else "") + odd)


def review_fixtures(m):
    write(f"{m}/extra.bin", "extra data\n")
    other = "[Runtime]\nname=org.t.Other\nruntime=org.t.Other/x86_64/1\nsdk=org.t.Other/x86_64/1\n"
    for repo, key in (("flathub", "flat"), ("rogue", "wrong")):
        publish(f"{m}/{repo}", OTHER, other, key)
    repos = {
        "extra-data": extra_meta(),
        "extra-data-no-runtime": extra_meta(no_runtime=True),
        "extra-data-odd": extra_meta(odd="future-key=1\n"),
        "extra-data-own-runtime": extra_meta(own=True),
    }
    for repo, meta in repos.items():
        publish(f"{m}/{repo}", APP, app_meta(RT, EXTRA_POINT), "right")
        publish(f"{m}/{repo}", EXTRA, meta, "right")
        summary(f"{m}/{repo}", "right")
    for name, extra in [*ODD_GROUPS.items(), ("free", FREE_GROUPS)]:
        publish(f"{m}/group-{name}", APP, app_meta(RT, extra), "right")
        summary(f"{m}/group-{name}", "right")
    summary(f"{m}/flathub", "flat")
    summary(f"{m}/rogue", "wrong")


SETUP.append(review_fixtures)
