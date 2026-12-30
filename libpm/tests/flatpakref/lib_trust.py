"""Sources and the shipped Flathub definition. Loaded by harness.py."""


# ---------------------------------------------------------------- the shipped Flathub definition
REMOTES_D = "/usr/share/flatpak/remotes.d"


@contextlib.contextmanager
def shipped(name, content):
    """Puts a definition where Flatpak looks for distribution remotes (a tmpfs in this sandbox)."""
    write(f"{REMOTES_D}/{name}", content)
    try:
        yield
    finally:
        os.unlink(f"{REMOTES_D}/{name}")


def definition(key):
    encoded = base64.b64encode(open(f"{T}/{key}.pub", "rb").read()).decode()
    return f"[Flatpak Repo]\nTitle=Flathub\nUrl=https://dl.flathub.org/repo/\nGPGKey={encoded}\n"


def fresh_system(name, title, initialized):
    """A case whose system installation has no Flathub of its own yet."""
    c = Case(name, title)
    shutil.rmtree(c.system)
    os.makedirs(c.system)
    if initialized:
        run("ostree", "init", f"--repo={c.system}/repo", "--mode=bare-user-only")
    return c


def source_env(repo, key, **more):
    return {"POND_PM_SOURCE_URL": url(repo), "POND_PM_SOURCE_FPR": FPR[key], **more}
