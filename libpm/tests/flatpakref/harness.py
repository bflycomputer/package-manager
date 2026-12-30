"""Drives the real `pm flatpakref` against signed local repositories. Runs only inside run.sh's sandbox."""
import base64, configparser, contextlib, errno, functools, glob, gzip, hashlib, http.server, json, os, queue, re, resource, shutil
import socket, ssl, subprocess, sys, threading, time

T = "/tmp/p"
HERE = os.path.dirname(os.path.abspath(__file__))
PM, PM_RELEASE, UNIT = os.environ.get("PM"), os.environ.get("PM_RELEASE"), os.environ.get("UNIT")
DATA = os.environ.get("FLATHUB_DATA")
APPID = "org.t.Hello"
APP, RT = f"app/{APPID}/x86_64/stable", "runtime/org.t.Platform/x86_64/1"
PROXY, TLS_PORT = 8080, 8443


def require_sandbox():
    bad = [p + " is visible" for p in ("/run/dbus", "/run/user") if os.path.exists(p)]
    try:
        open("/var/lib/.pond-write-test", "w").close()
        os.unlink("/var/lib/.pond-write-test")
        bad.append("/var/lib is writable")
    except OSError as e:
        if e.errno != errno.EROFS:
            bad.append("/var/lib write test did not fail with EROFS")
    links = [l.split(":")[0].strip() for l in open("/proc/net/dev").readlines()[2:]]
    if links != ["lo"]:
        bad.append(f"network not unshared {links}")
    if open("/proc/1/comm").read().strip() != "bwrap":
        bad.append("no private PID namespace")
    import pwd
    real = pwd.getpwuid(os.getuid()).pw_dir
    if os.path.exists(f"{real}/.local") or os.path.exists(f"{real}/.var"):
        bad.append("the real HOME is visible")
    if any(k.startswith("DBUS_") for k in os.environ):
        bad.append("a D-Bus address is set")
    if bad:
        sys.exit("REFUSING TO RUN, not sandboxed: " + "; ".join(bad))


# ---------------------------------------------------------------- HTTPS server and proxy
def serve():
    """Every HTTPS host reaches this server through the proxy; dl.flathub.org/repo/ is www/repo."""
    class H(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *a):
            with open(f"{T}/requests.log", "a") as log:
                log.write(f"{self.path}\n")

        def do_GET(self):
            # As Flathub does: a commit object is served only to a request that names its ref.
            if self.path.endswith(".commit") and not self.headers.get("Flatpak-Ref"):
                self.send_error(403)
            else:
                super().do_GET()

        def copyfile(self, src, dst):
            if os.path.exists(f"{T}/slow-commit") and self.path.endswith(".commit"):
                open(f"{T}/commit-requested", "w").close()
                for _ in range(600):
                    if not os.path.exists(f"{T}/slow-commit"):
                        break
                    time.sleep(0.05)
            if os.path.exists(f"{T}/slow") and os.fstat(src.fileno()).st_size > 1 << 20:
                dst.write(src.read(1 << 20))
                dst.flush()
                open(f"{T}/middownload", "w").close()
                for _ in range(600):
                    if not os.path.exists(f"{T}/slow"):
                        break
                    time.sleep(0.05)
            shutil.copyfileobj(src, dst)

    def pipe(a, b):
        try:
            while chunk := a.recv(65536):
                b.sendall(chunk)
        except OSError:
            pass
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def tunnel(client):
        head = b""
        while b"\r\n\r\n" not in head:
            if not (chunk := client.recv(4096)):
                return
            head += chunk
        upstream = socket.create_connection(("127.0.0.1", TLS_PORT))
        client.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
        threading.Thread(target=pipe, args=(client, upstream), daemon=True).start()
        pipe(upstream, client)

    def proxy():
        listener = socket.create_server(("127.0.0.1", PROXY), reuse_port=False)
        while True:
            threading.Thread(target=tunnel, args=(listener.accept()[0],), daemon=True).start()

    http.server.ThreadingHTTPServer.allow_reuse_address = True
    http.server.ThreadingHTTPServer.handle_error = lambda *a: None
    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", TLS_PORT), functools.partial(H, directory=f"{T}/www"))
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(f"{os.environ['TLS']}/server.pem", f"{os.environ['TLS']}/server.key")
    httpd.socket = context.wrap_socket(httpd.socket, server_side=True)
    threading.Thread(target=proxy, daemon=True).start()
    httpd.serve_forever()


if __name__ == "__main__" and sys.argv[1:2] == ["serve"]:
    serve()

require_sandbox()

SERVER = []


def start_server():
    p = subprocess.Popen([sys.executable, "-B", __file__, "serve"], env=os.environ)
    for _ in range(100):
        try:
            for port in (PROXY, TLS_PORT):
                socket.create_connection(("127.0.0.1", port)).close()
            break
        except OSError:
            time.sleep(0.05)
    if p.poll() is not None:
        sys.exit("server did not start")
    SERVER[:] = [p]


def stop_server():
    SERVER[0].kill()
    SERVER[0].wait()


def url(repo):
    return "https://dl.flathub.org/repo/" if repo == "flathub" else f"https://repo.test/{repo}"


def run(*a, check=True, env=None):
    p = subprocess.run(a, capture_output=True, text=True, errors="replace", env=env, timeout=120)
    if check and p.returncode:
        raise RuntimeError(f"setup failed: {a}\n{p.stderr[-800:]}")
    return p


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    open(path, "w").write(text)


# ---------------------------------------------------------------- fixtures
FPR = {}


def make_keys():
    os.makedirs(f"{T}/gpg", mode=0o700)
    for name in ("right", "wrong", "flat"):
        run("gpg", "--homedir", f"{T}/gpg", "--batch", "--passphrase", "", "--quick-gen-key",
            f"{name} <{name}@invalid>", "rsa2048", "sign", "never")
        run("gpg", "--homedir", f"{T}/gpg", "--batch", "--output", f"{T}/{name}.pub", "--export", f"{name}@invalid")
        out = run("gpg", "--homedir", f"{T}/gpg", "--with-colons", "--fingerprint", f"{name}@invalid").stdout
        FPR[name] = next(l.split(":")[9] for l in out.splitlines() if l.startswith("fpr"))
SERIAL = [0]


# ---------------------------------------------------------------- per-case state
ITEM = ["?"]
DONE, ALL, NOTES = [], [], []
# Each adds repositories to the master copy; the libraries register them.
SETUP = []


def reffile(repo, key, name=APPID, branch="stable"):
    encoded = base64.b64encode(open(f"{T}/{key}.pub", "rb").read()).decode()
    return f"[Flatpak Ref]\nName={name}\nBranch={branch}\nUrl={url(repo)}\nGPGKey={encoded}\n"


class Result:
    def __init__(self, events, code):
        self.events, self.code = events, code
        self.final = events[-1] if events else {}

    @property
    def installed(self):
        return self.final.get("result") == "installed"

    @property
    def error(self):
        return self.final.get("code")

    @property
    def refusals(self):
        return self.final.get("refusals", [])

    def event(self, name):
        return next((e for e in self.events if e["event"] == name), None)


class Proc:
    """A running `pm flatpakref install`, spoken to over the JSON-lines protocol."""
    def __init__(self, c, path, *extra, digest=None, binary=None, env=None, pass_fds=()):
        self.c = c
        self.digest = digest or hashlib.sha256(open(path, "rb").read()).hexdigest()
        self.p = subprocess.Popen(
            [binary or PM, "flatpakref", "install", path, "--sha256", self.digest, *extra],
            env={**c.env, **(env or {})}, pass_fds=pass_fds, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=open(f"{c.d}/stderr.log", "a"), text=True)
        self.events, self.lines, self.ended = [], queue.Queue(), False
        threading.Thread(target=self.pump, daemon=True).start()

    def pump(self):
        for line in self.p.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def send(self, command, digest=None):
        try:
            self.p.stdin.write(json.dumps({"command": command, "sha256": digest or self.digest}) + "\n")
            self.p.stdin.flush()
        except (BrokenPipeError, ValueError):
            pass

    def next(self, timeout=60):
        """The next event, or None when the output ends."""
        if self.ended:
            return None
        try:
            line = self.lines.get(timeout=timeout)
        except queue.Empty:
            if timeout < 1:
                raise
            raise RuntimeError(f"no event in {timeout}s; exit {self.p.poll()}; events {self.events}; "
                               f"stderr {open(f'{self.c.d}/stderr.log').read()[-600:]}")
        if line is None:
            self.ended = True
            return None
        try:
            event = json.loads(line)
        except ValueError:
            raise RuntimeError(f"not a protocol line on stdout: {line!r}")
        self.events.append(event)
        return event

    def until(self, name):
        while event := self.next():
            if event["event"] == name:
                return event
        raise RuntimeError(f"no {name} event: {self.events}")

    def finish(self):
        while self.next():
            pass
        self.p.wait(timeout=60)
        return Result(self.events, self.p.returncode)


class Case:
    def __init__(self, name, title, extra_installation=False):
        self.d = f"{T}/cases/{name}"
        self.user, self.system, self.extra = f"{self.d}/user", f"{self.d}/system", f"{self.d}/extra"
        for x in ("home", "cache", "data", "config", "run", "flatpak-config/installations.d", "system", "extra", "bin"):
            os.makedirs(f"{self.d}/{x}", mode=0o700)
        shutil.rmtree(f"{T}/www", ignore_errors=True)
        shutil.copytree(f"{T}/master", f"{T}/www", symlinks=True)
        os.symlink("flathub", f"{T}/www/repo")
        # Stand-ins that record use: privilege tools must never run; qs is the sidebar.
        for tool in ("pkexec", "sudo", "run0", "su", "qs"):
            write(f"{self.d}/bin/{tool}", f'#!/bin/sh\necho "{tool} $*" >>"{self.d}/{"qs" if tool == "qs" else "privilege"}.log"\n')
            os.chmod(f"{self.d}/bin/{tool}", 0o700)
        self.env = dict(
            PATH=f"{self.d}/bin:/usr/bin", LANG="C.UTF-8", HOME=f"{self.d}/home", XDG_CACHE_HOME=f"{self.d}/cache",
            XDG_DATA_HOME=f"{self.d}/data", XDG_CONFIG_HOME=f"{self.d}/config", XDG_RUNTIME_DIR=f"{self.d}/run",
            FLATPAK_CONFIG_DIR=f"{self.d}/flatpak-config", https_proxy=f"http://127.0.0.1:{PROXY}",
            # Selects scratch locations only; isolation comes from the sandbox.
            FLATPAK_USER_DIR=self.user, FLATPAK_SYSTEM_DIR=self.system,
            # The test build trusts this key as Flathub's. Release builds ignore it.
            POND_PM_TEST_FLATHUB_FPR=FPR["flat"])
        run("ostree", "init", f"--repo={self.system}/repo", "--mode=bare-user-only")
        if extra_installation:
            write(f"{self.d}/flatpak-config/installations.d/extra.conf",
                  f'[Installation "extra"]\nPath={self.extra}\nDisplayName=Extra\n')
            run("ostree", "init", f"--repo={self.extra}/repo", "--mode=bare-user-only")
        self.results, self.name, self.item = [], name, ITEM[0]
        print(f"\n=== [{self.item}] {name}: {title}")
        # System scope holds the stand-in for the real Flathub definition.
        self.remote("flathub", "flathub", "flat", scope="system")
        self.remote("unrelated", "app", "right")
        DONE.append(self)

    def fp(self, *a, scope="user", check=True):
        flag = {"user": "--user", "system": "--system", "extra": "--installation=extra"}[scope]
        cmd = ([] if scope == "user" else ["unshare", "-r"]) + ["flatpak", a[0], flag, *a[1:]]
        return run(*cmd, env=self.env, check=check)

    def remote(self, name, repo, key, scope="user"):
        args = ["--no-gpg-verify"] if key is None else [f"--gpg-import={T}/{key}.pub"]
        self.fp("remote-add", "--if-not-exists", *args, name, url(repo), scope=scope)

    def preinstall(self, remote, *refs, scope="user", alone=False):
        flags = ["--no-deps", "--no-related"] if alone else []
        for ref in refs:
            self.fp("install", "-y", "--noninteractive", *flags, remote, ref, scope=scope)

    def file(self, repo="app", key="right", text=None, path=None):
        path = path or f"{self.d}/app.flatpakref"
        write(path, reffile(repo, key) if text is None else text)
        return path

    def pm(self, *args, binary=None):
        p = subprocess.run([binary or PM, "flatpakref", *args], env=self.env, capture_output=True,
                           text=True, errors="replace", timeout=60, stdin=subprocess.DEVNULL)
        result = Result([json.loads(l) for l in p.stdout.splitlines()], p.returncode)
        self.show(result)
        return result

    def install(self, repo="app", key="right", consent=True, act=None, on_middownload=None, **kw):
        for marker in ("middownload", "requests.log"):
            if os.path.exists(f"{T}/{marker}"):
                os.unlink(f"{T}/{marker}")
        proc = Proc(self, self.file(repo, key), **kw)
        stalls, self.stalled = act in ("cancel", "cancel-ready") or on_middownload, False
        if stalls:
            open(f"{T}/slow", "w").close()
        deadline = time.time() + 90
        while time.time() < deadline:
            if os.path.exists(f"{T}/middownload") and not self.stalled:
                self.stalled = True
                if on_middownload:
                    on_middownload(proc.p)
                if act == "cancel":
                    proc.send("cancel")
            try:
                event = proc.next(timeout=0.05)
            except queue.Empty:
                continue
            if event is None:
                break
            if event["event"] == "flathub_consent_required":
                proc.send("allow_flathub" if consent else "deny_flathub")
            if event["event"] == "plan":
                proc.send("cancel" if act == "decline" else "confirm")
                if act == "cancel-ready":
                    proc.send("cancel")
        if os.path.exists(f"{T}/slow"):
            os.unlink(f"{T}/slow")
        proc.p.wait(timeout=60)
        result = Result(proc.events, proc.p.returncode)
        self.show(result)
        return result

    def downloaded(self):
        """Whether the last install fetched any file content."""
        log = f"{T}/requests.log"
        return os.path.exists(log) and bool(re.search(r"\.(filez|dirtree)$", open(log).read(), re.M))

    def show(self, result):
        for e in result.events:
            if e["event"] == "progress":
                continue
            if e["event"] == "plan":
                for o in e["operations"]:
                    print(f"    PLAN {o['kind']} {o['ref']} from {o['remote']}")
            elif e["event"] == "error":
                for r in e["refusals"]:
                    print(f"    REFUSE {r}")
                print(f"    error {e['code']}: {e['message'][:160] if not e['refusals'] else ''}".rstrip(": "))
            else:
                print(f"    {e['event']} {e.get('result', '')}".rstrip())

    def check(self, label, ok):
        self.results.append((label, bool(ok)))
        print(f"  {'PASS' if ok else 'FAIL'}: {label}")

    def snapshot(self):
        found = {}
        for base, dirs, files in os.walk(self.user):
            rel_base = os.path.relpath(base, self.user)
            if rel_base == "repo/objects":
                dirs[:] = []
                continue
            for n in dirs + files:
                rel, path = os.path.normpath(f"{rel_base}/{n}"), f"{base}/{n}"
                deployed = re.match(r"((app|runtime)/[^/]+/[^/]+/[^/]+)/active$", rel)
                if deployed:
                    found[f"installed {deployed[1]}"] = os.path.basename(os.readlink(path))
                if rel in ("repo/config", "repo/objects") or re.match(r"(app|runtime)/[^/]+/", rel):
                    continue
                if rel.startswith("repo/tmp/staging-"):
                    rel = re.sub(r"staging-[^/]*?(-lock)?(/.*)?$", r"staging-*\1", rel)
                if rel.endswith(".trustedkeys.gpg"):
                    found[rel] = hashlib.sha256(open(path, "rb").read()).hexdigest()[:12]
                else:
                    found[rel] = "dir" if os.path.isdir(path) and not os.path.islink(path) else "file"
        config = configparser.ConfigParser(interpolation=None, delimiters=("=",))
        config.read(f"{self.user}/repo/config")
        for s in config.sections():
            found[f"config [{s}]"] = " ".join(f"{k}={v}" for k, v in sorted(config[s].items()))
        return found

    def size(self):
        files = total = 0
        for base, _, names in os.walk(self.user):
            for n in names:
                files += 1
                total += os.lstat(f"{base}/{n}").st_size
        return files, total

    def system_state(self):
        """Names and contents of everything in the system installations."""
        found = {}
        for root in (self.system, self.extra):
            for base, _, names in os.walk(root):
                for n in names:
                    path = f"{base}/{n}"
                    found[path] = os.readlink(path) if os.path.islink(path) else hashlib.sha256(open(path, "rb").read()).hexdigest()
        return found

    def restored(self, before, label=""):
        """Accepted cleanup: remotes, keys, config and installs restored; only cache/partial files differ."""
        after = self.snapshot()
        changed = {k for k in before.keys() | after.keys() if before.get(k) != after.get(k)}
        remotes = sorted(k for k in changed if k.startswith("config [") or k.endswith("trustedkeys.gpg"))
        installs = sorted(k for k in changed if k.startswith("installed "))
        cache = re.compile(r"repo/tmp(/|$)|repo/state/[0-9a-f]+\.commitpartial$|repo/\.lock$|\.removed$|\.changed$")
        other = sorted(k for k in changed - set(remotes) - set(installs)
                       if not cache.match(k) and "dir" not in (before.get(k), after.get(k)))
        self.check(f"{label}remotes, keys and config restored {remotes or ''}".strip(), not remotes)
        self.check(f"{label}installed refs restored {installs or ''}".strip(), not installs)
        self.check(f"{label}only cache/partial files differ {other or ''}".strip(), not other)


def case(item):
    def add(fn):
        ALL.append((item, fn))
        return fn
    return add


def refused(c, out, *named):
    """Refused, nothing fetched, and one message names every string in `named`."""
    c.check("refused as untrusted_dependency", out.error == "untrusted_dependency")
    c.check("no objects downloaded", not c.downloaded())
    if named:
        c.check(f"message names {' and '.join(named)}", any(all(n in r for n in named) for r in out.refusals))


def unit(c, name, **env):
    """Runs one ignored libpm test, which calls the backend's own functions."""
    p = run(UNIT, "--exact", name, "--ignored", "--nocapture", env={**c.env, "POND_PM_SANDBOX": "1", **env}, check=False)
    if p.returncode or "1 passed" not in p.stdout:
        raise RuntimeError(f"{name} failed: {p.stdout[-600:]}{p.stderr[-600:]}")
    return p.stdout.splitlines()


def bad_files():
    """A good reference file and variants that must be refused, with the code for each."""
    good = reffile("app", "right")
    two_keys = base64.b64encode(open(f"{T}/right.pub", "rb").read() + open(f"{T}/wrong.pub", "rb").read()).decode()
    return good, {
        "not a key file": ("nonsense", "malformed"),
        "second group": (good + "[Other]\n", "malformed"),
        "unsigned": (re.sub(r"GPGKey=.*\n", "", good), "unsigned"),
        "duplicate key": (good + "Url=https://repo.test/rogue\n", "duplicate_key"),
        "oversized": (good + "#" * 70000, "file_too_large"),
        "runtime": (good + "IsRuntime=true\n", "runtime_unsupported"),
        "HTTP URL": (good.replace("Url=https", "Url=http"), "insecure_url"),
        "user in URL": (good.replace("https://", "https://u:p@"), "insecure_url"),
        "path as name": (good.replace(APPID, "../../etc"), "malformed"),
        "key is not a key": (re.sub(r"GPGKey=.*", "GPGKey=aGVsbG8=", good), "bad_key"),
        "two keys": (re.sub(r"GPGKey=.*", f"GPGKey={two_keys}", good), "bad_key"),
    }


def limit_memory():
    resource.setrlimit(resource.RLIMIT_AS, (3 << 30, 3 << 30))


def requests():
    return open(f"{T}/requests.log").read() if os.path.exists(f"{T}/requests.log") else ""


# ---------------------------------------------------------------- backend functions, called directly
def told(lines, word):
    return [l.split(" ", 1)[1] for l in lines if l.startswith(word + " ")]


# ----------------------------------------------------------------
def main():
    # Libraries and case files share this namespace. The order of the case files is the order they run in.
    for path in sorted(glob.glob(f"{HERE}/lib_*.py")) + sorted(glob.glob(f"{HERE}/cases_*.py")):
        exec(compile(open(path).read(), path, "exec"), globals())
    os.makedirs(T)
    os.environ["HOME"] = T
    print(run("flatpak", "--version").stdout.strip(), "| sandbox checks passed")
    make_keys()
    os.makedirs(f"{T}/master")
    for setup in SETUP:
        setup(f"{T}/master")
    start_server()
    errors = []
    only = sys.argv[1:]
    for item, fn in ALL:
        ITEM[0] = item
        if only and fn.__name__ not in only:
            continue
        try:
            fn()
        except Exception as e:
            errors.append(f"{fn.__name__}: {e}")
            print(f"  PROBE ERROR in {fn.__name__}: {type(e).__name__}: {e}")
    stop_server()
    print("\n=== summary")
    for c in DONE:
        failed = [label for label, ok in c.results if not ok]
        print(f"{'FAIL' if failed else 'PASS'}  [{c.item}] {c.name} ({len(c.results)})" + (f"  [{'; '.join(failed)}]" if failed else ""))
    if NOTES:
        print("\n=== observed\n" + "\n".join(NOTES))
    if not DATA:
        print("\nSKIPPED: real Flathub commits and whole-index coverage (POND_PM_FLATHUB_DATA not set)")
    print("\n=== by item")
    for item in dict.fromkeys(c.item for c in DONE):
        checks = [ok for c in DONE if c.item == item for _, ok in c.results]
        print(f"{'PASS' if all(checks) else 'FAIL'}  {item}: {sum(checks)}/{len(checks)} checks")
    fails = sum(not ok for c in DONE for _, ok in c.results)
    print(f"failed checks: {fails}, errors: {len(errors)}")
    sys.exit(2 if errors else 1 if fails else 0)


if __name__ == "__main__":
    main()
