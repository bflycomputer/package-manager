"""The metadata recognizer over the real Flathub index. Loaded by harness.py."""


def index_metadata():
    from gi.repository import GLib
    raw = gzip.decompress(open(f"{DATA}/sub.gz", "rb").read())
    v = GLib.Variant.new_from_bytes(GLib.VariantType("(a(s(taya{sv}))a{sv})"), GLib.Bytes.new(raw), False)
    refs, out = v.get_child_value(0), {}
    for i in range(refs.n_children()):
        entry = refs.get_child_value(i)
        data = entry.get_child_value(1).get_child_value(2).unpack().get("xa.data")
        if data:
            out[entry.get_child_value(0).get_string()] = data[2]
    return out


def refused_apps(refs, apps, odd):
    """Apps whose walk (runtime, then every extension matching a declared point) reaches an odd ref."""
    named = {}
    for ref in refs:
        if ref.startswith("runtime/"):
            _, name, _, branch = ref.split("/")
            named.setdefault(branch, []).append((name, ref))

    @functools.lru_cache(maxsize=None)
    def matched(ref):
        out = []
        for name, body in re.findall(r"(?ms)^\[Extension ([^\]@]+)[^\]]*\]\n(.*?)(?=^\[|\Z)", refs[ref]):
            keys = dict(re.findall(r"(?m)^([\w/-]+)[ \t]*=[ \t]*(.*?)[ \t]*$", body))
            branches = (keys.get("versions", "") + ";" + keys.get("version", "")).split(";")
            for branch in {b for b in branches if b} or {ref.split("/")[3]}:
                out += [r for n, r in named.get(branch, []) if n == name
                        or (keys.get("subdirectories") == "true" and n.startswith(name + "."))]
        return tuple(out)

    hit = []
    for app, meta in apps.items():
        runtime = "runtime/" + re.search(r"(?m)^runtime\s*=\s*(\S+)", meta)[1]
        seen, queue_ = set(), [app, runtime]
        while queue_:
            ref = queue_.pop()
            if ref not in seen and ref in refs:
                seen.add(ref)
                queue_ += matched(ref)
        if seen & odd:
            hit.append(app)
    return hit


@case("2 dependencies")
def real_metadata_coverage():
    if not DATA:
        return
    c = Case("real-metadata-coverage", "the recognizer over every x86_64 ref in the real Flathub index")
    d = f"{c.d}/lint"
    os.makedirs(d)
    mine = {r: m for r, m in index_metadata().items() if r.split("/")[2:3] == ["x86_64"]}
    for ref, meta in mine.items():
        write(f"{d}/{ref.replace('/', '~')}", meta)
    out = unit(c, "flatpakref::walk::tests::recognizes_every_file_in_directory", POND_PM_METADATA_DIR=d)
    odd = {l.split()[1].replace("~", "/"): l.split(" ", 2)[2] for l in out if l.startswith("UNRECOGNIZED")}
    for ref, why in sorted(odd.items()):
        print(f"    {ref}: {why}")
    apps = {r: m for r, m in mine.items() if r.startswith("app/")}
    hit = refused_apps(mine, apps, set(odd))
    NOTES.append(f"real Flathub index: {len(odd)} of {len(mine)} x86_64 refs not understood; {len(hit)} of {len(apps)} apps would be refused")
    c.check("no real app is refused", mine and not hit)
