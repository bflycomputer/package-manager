"""Looking at what an install run did. Loaded by harness.py."""


def commits_of(snapshot):
    return {k.split(" ", 1)[1]: v for k, v in snapshot.items() if k.startswith("installed ")}


# ---------------------------------------------------------------- what an unfinished run leaves
def reported(out):
    """The refs and remotes a run said it had left in place."""
    event = out.event("leftovers") or {}
    return event.get("refs", []), event.get("remotes", []), event.get("message", "")


def newly_installed(c, before):
    return {k.split(" ", 1)[1] for k in c.snapshot() if k.startswith("installed ") and k not in before}


def kept_and_reported(c, before, out, expected, their_pin=""):
    """The run left exactly `expected` installed and said so. Of remotes and keys it added only its
    own, hidden, and possibly an ordinary flathub; everything that was there is as it was. `their_pin`
    is a runtime that the test had another process install, which Flatpak records in the config."""
    refs, remotes, message = reported(out)
    left = newly_installed(c, before)
    c.check(f"what the run installed stays {sorted(left)}", left == set(expected))
    c.check("all of it is reported", set(expected) <= set(refs))
    c.check("with the command", f"flatpak uninstall --user --no-related {' '.join(refs)}" in message)
    after = c.snapshot()
    settings = lambda s: {k: v for k, v in s.items() if k.startswith("config [") or k.endswith("trustedkeys.gpg")}
    was, now = settings(before), settings(after)
    if their_pin:
        now["config [core]"] = now["config [core]"].replace(f" xa.pinned={their_pin}", "")
    changed = sorted(k for k, v in was.items() if now.get(k) != v)
    c.check(f"remotes, keys and config that were there are unchanged {changed or ''}".strip(), not changed)
    added = {k: v for k, v in now.items() if k not in was}
    ours = sorted(k.split('"')[1] for k in added if k.startswith('config [remote "pond-'))
    c.check(f"its own remote is kept {ours}", len(ours) == 1)
    names = ours + (["flathub"] if 'config [remote "flathub"]' in added else [])
    expected_keys = {f'config [remote "{n}"]' for n in names} | {f"repo/{n}.trustedkeys.gpg" for n in names}
    c.check(f"and nothing else is added {sorted(set(added) - expected_keys) or ''}".strip(), set(added) == expected_keys)
    c.check("its own remote is hidden", ours and all("noenumerate=true" in added[f'config [remote "{n}"]'] for n in ours))
    flathub = added.get('config [remote "flathub"]')
    if flathub:
        c.check("the added flathub is left as an ordinary remote",
                not any(x in flathub for x in ("pond-pm:", "url-is-set", "comment-is-set", "noenumerate=true")))


def next_run(c):
    """Any later run sweeps first; this one is cancelled at once."""
    proc = Proc(c, c.file())
    proc.p.stdin.close()
    out = proc.finish()
    c.show(out)
    return out
