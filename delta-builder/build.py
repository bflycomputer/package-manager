from __future__ import annotations

import hashlib
import json
import sys
import tarfile
import time
from compression import zstd
from http.client import HTTPException
from io import BytesIO
from pathlib import Path
from typing import Any, Iterator
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from zlib import crc32

from bsdiff import apply, make


ORIGIN = "https://repo.butterfly.so"
MIRROR = "https://fastly.mirror.pkgbuild.com"
ARCHIVE = "https://archive.archlinux.org"
REPOSITORIES = ("pond", "core", "extra", "multilib")
WINDOW = 30 * 86400
VERSIONS = 3
CUTOFF = 0.7
MAX_SIZE = 2**30
TIME_LIMIT = 45 * 60

Fields = dict[str, list[str]]


class BuildError(Exception):
    pass


def fetch(url: str) -> bytes | None:
    request = Request(url, headers={"User-Agent": "pond-deltas"})
    for delay in (5, 15, None):
        try:
            with urlopen(request, timeout=60) as response:
                return response.read()
        except (OSError, HTTPException) as error:
            if isinstance(error, HTTPError) and error.code == 404:
                return None
            if delay is None:
                raise BuildError(f"unable to download {url}: {error}") from error
        time.sleep(delay)


def location(repository: str, filename: str) -> str:
    if repository == "pond":
        return f"{ORIGIN}/x86_64/{filename}"
    return f"{MIRROR}/{repository}/os/x86_64/{filename}"


def download(repository: str, filename: str) -> bytes:
    package = fetch(location(repository, filename))
    if package is None and repository != "pond":
        package = fetch(f"{ARCHIVE}/packages/.all/{filename}")
    if package is None:
        raise BuildError(f"{filename} is no longer available")
    return package


def read_database(data: bytes) -> dict[str, Fields]:
    packages = {}
    with tarfile.open(fileobj=BytesIO(data), mode="r:*") as archive:
        for member in archive:
            if not member.name.endswith("/desc"):
                continue
            fields = {}
            for section in archive.extractfile(member).read().decode().split("\n\n"):
                lines = section.strip().split("\n")
                if lines[0].startswith("%"):
                    fields[lines[0].strip("%")] = lines[1:]
            packages[fields["NAME"][0]] = fields
    return packages


def read_packages() -> dict[str, Fields]:
    packages: dict[str, tuple[str, Fields]] = {}
    for repository in REPOSITORIES:
        data = fetch(location(repository, f"{repository}.db"))
        if data is None:
            raise BuildError(f"the {repository} database is missing")
        for name, fields in read_database(data).items():
            packages.setdefault(name, (repository, fields))
    return {f"{repository}/{name}": fields for name, (repository, fields) in packages.items()}


def missing(state: dict[str, Any], package: str, target: str, now: float) -> dict[str, str]:
    versions = state["packages"].get(package, {})
    released = versions.get(target, [now])[0]
    bases = [
        base
        for base in sorted(versions, key=versions.get)
        if base != target and versions[base][1] >= released - WINDOW
    ]
    repository = package.split("/")[0]
    keys = {base: f"deltas/{repository}/{target}/{base}.bsdiff" for base in bases[-VERSIONS:]}
    return {base: key for base, key in keys.items() if key not in state["deltas"]}


def build(package: str, fields: Fields, bases: dict[str, str]) -> Iterator[tuple[str, bytes]]:
    repository, target = package.split("/")[0], fields["FILENAME"][0]
    if int(fields["ISIZE"][0]) > MAX_SIZE:
        yield from ((key, b"") for key in bases.values())
        return
    compressed = download(repository, target)
    if hashlib.sha256(compressed).hexdigest() != fields["SHA256SUM"][0]:
        raise BuildError(f"{target} does not match the database")
    limit = CUTOFF * len(compressed)
    new = zstd.decompress(compressed)
    del compressed
    for base, key in bases.items():
        try:
            old = zstd.decompress(download(repository, base))
        except BuildError as error:
            print(f"::warning::{error}", flush=True)
            continue
        if max(len(old), len(new)) > MAX_SIZE:
            yield key, b""
            continue
        delta = make(old, new)
        if apply(old, delta) != new:
            raise BuildError(f"the delta from {base} does not reproduce {target}")
        yield key, delta if len(delta) < limit else b""


def build_shard(shard: int, shards: int, output: Path) -> dict[str, list[Any]]:
    deadline = time.monotonic() + TIME_LIMIT
    stored = fetch(f"{ORIGIN}/deltas/state.json")
    if stored is None:
        raise BuildError("the delta state is missing")
    state = json.loads(stored)
    if state["schema"] != 1:
        raise BuildError("the delta state has an unknown schema")
    results: dict[str, list[Any]] = {}
    for package, fields in read_packages().items():
        target = fields["FILENAME"][0]
        bases = missing(state, package, target, time.time())
        if not bases or crc32(package.encode()) % shards != shard:
            continue
        if time.monotonic() > deadline:
            print("::warning::out of time, the next run will continue", flush=True)
            break
        try:
            for key, delta in build(package, fields, bases):
                results[key] = [package, target, len(delta)]
                print(f"{len(delta):>10} {key}", flush=True)
                if delta:
                    path = output / key
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(delta)
        except (BuildError, zstd.ZstdError) as error:
            print(f"::warning::{target}: {error}", flush=True)
    if results:
        output.mkdir(parents=True, exist_ok=True)
        (output / f"results-{shard}.json").write_text(json.dumps(results))
    return results


if __name__ == "__main__":
    build_shard(int(sys.argv[1]), int(sys.argv[2]), Path(sys.argv[3]))
