from __future__ import annotations

import hashlib
import io
import json
import os
import tarfile
import tempfile
import time
import unittest
from compression import zstd
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

import bsdiff
import build


def tar(files: dict[str, bytes]) -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name, content in files.items():
            member = tarfile.TarInfo(name)
            member.size = len(content)
            archive.addfile(member, io.BytesIO(content))
    return buffer.getvalue()


class PatchTests(unittest.TestCase):
    def test_patches_follow_files_that_move_change_and_disappear(self) -> None:
        module, library, driver = (os.urandom(size) for size in (200_000, 100_000, 50_000))
        old = tar({
            "gone": b"old",
            "modules/7.3.9-1/a.ko": module,
            "lib.so.1": library,
            "libdriver-4cb4c6eac2e5a36e.so": driver,
        })
        new = tar({
            "added": b"new",
            "lib.so.1": library[:50_000] + b"inserted" + library[50_000:],
            "modules/7.4.0-1/a.ko": module,
            "libdriver-50aae87d32cf0b58.so": driver,
            "empty": b"",
        })
        delta = bsdiff.make(old, new)
        self.assertEqual(bsdiff.apply(old, delta), new)
        self.assertLess(len(delta), 2_000)
        with patch.object(bsdiff, "MAX_MEMORY", 0):
            delta = bsdiff.make(old, new)
        self.assertEqual(bsdiff.apply(old, delta), new)
        self.assertGreater(len(delta), 100_000)


class BuildTests(unittest.TestCase):
    def setUp(self) -> None:
        self.shared = os.urandom(300_000)
        self.state = {"schema": 1, "packages": {}, "deltas": {}}
        self.files: dict[str, bytes] = {}
        self.databases: dict[str, dict[str, bytes]] = {name: {} for name in build.REPOSITORIES}

    def add(self, package: str, versions: int) -> None:
        repository, name = package.split("/")
        now = int(time.time())
        for version in range(1, versions + 1):
            filename = f"{name}-{version}-1-any.pkg.tar.zst"
            data = zstd.compress(tar({"fixture": self.shared + f"version {version}".encode()}))
            self.files[build.location(repository, filename)] = data
            if version < versions:
                seen = now - (versions - version) * 3600
                self.state["packages"].setdefault(package, {})[filename] = [seen, seen + 3600]
        self.databases[repository][name] = (
            f"%NAME%\n{name}\n\n%FILENAME%\n{filename}\n\n%ISIZE%\n1000\n\n"
            f"%SHA256SUM%\n{hashlib.sha256(data).hexdigest()}\n\n"
        ).encode()

    def build(self) -> dict[str, list]:
        files = dict(self.files)
        files[f"{build.ORIGIN}/deltas/state.json"] = json.dumps(self.state, sort_keys=True).encode()
        for repository, packages in self.databases.items():
            database = tar({f"{name}-1/desc": desc for name, desc in packages.items()})
            files[build.location(repository, f"{repository}.db")] = database
        with tempfile.TemporaryDirectory() as temporary, patch.object(build, "fetch", files.get):
            output = Path(temporary) / "out"
            with redirect_stdout(io.StringIO()):
                results = build.build_shard(0, 1, output)
            written = {
                path.relative_to(output).as_posix(): path.stat().st_size
                for path in output.rglob("*.bsdiff")
            }
            self.assertEqual(written, {key: size for key, (_, _, size) in results.items() if size})
        return results

    def test_the_last_versions_are_built_once_with_pond_first(self) -> None:
        self.add("extra/app", 12)
        self.add("pond/shell", 2)
        self.add("core/new", 1)
        results = self.build()
        self.assertEqual(
            list(results),
            ["deltas/pond/shell-2-1-any.pkg.tar.zst/shell-1-1-any.pkg.tar.zst.bsdiff"]
            + [
                f"deltas/extra/app-12-1-any.pkg.tar.zst/app-{version}-1-any.pkg.tar.zst.bsdiff"
                for version in (9, 10, 11)
            ],
        )
        self.assertTrue(all(0 < size < 2_000 for _, _, size in results.values()))
        self.state["deltas"] = results
        self.assertEqual(self.build(), {})

    def test_failures_are_left_for_the_next_run(self) -> None:
        self.add("extra/app", 3)
        self.add("extra/corrupt", 2)
        del self.files[build.location("extra", "app-1-1-any.pkg.tar.zst")]
        corrupt = zstd.compress(tar({"fixture": self.shared}))
        self.files[build.location("extra", "corrupt-2-1-any.pkg.tar.zst")] = corrupt
        self.assertEqual(
            list(self.build()),
            ["deltas/extra/app-3-1-any.pkg.tar.zst/app-2-1-any.pkg.tar.zst.bsdiff"],
        )


if __name__ == "__main__":
    unittest.main()
