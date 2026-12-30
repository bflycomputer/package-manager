#!/usr/bin/env python3
"""GUI tests against fake_pm.py. Needs a display; run.sh provides a private one."""

import json
import os
import tempfile
import time
import unittest

import app
import backend
from gi.repository import Adw, Gio, GLib, Gtk

HERE = os.path.dirname(os.path.abspath(__file__))
SHA = "a" * 64
INSPECTED = {"event": "inspected", "sha256": SHA, "app_id": "org.example.App", "branch": "stable",
             "url": "https://example.org/repo/", "key_fingerprint": "ABCD", "publisher_verified": False,
             "installed": False, "in_catalog": False}
CONSENT = {"event": "flathub_consent_required", "sha256": SHA, "name": "flathub",
           "url": "https://dl.flathub.org/repo/"}
PLAN = {"event": "plan", "sha256": SHA, "permissions": {"Context": {"shared": "network;"}}, "operations": [
    {"ref": "runtime/org.example.Platform/x86_64/1", "kind": "update", "remote": "flathub",
     "download_size": 1, "installed_size": 2, "extra_data": [
         {"name": "blob", "url": "https://elsewhere.example/blob", "size": 3, "sha256": "b" * 64}]},
    {"ref": "app/org.example.App/x86_64/stable", "kind": "install", "remote": "pond-x",
     "download_size": 1, "installed_size": 2, "extra_data": []}]}
DONE = {"event": "done", "result": "installed", "app_id": "org.example.App", "branch": "stable"}
CANCELLED = {"event": "error", "code": "cancelled", "message": "cancelled"}


def emit(event):
    return {"emit": event}


def expect(command):
    return {"expect": command}


def widgets(widget):
    yield widget
    child = widget.get_first_child()
    while child:
        yield from widgets(child)
        child = child.get_next_sibling()


class Screens(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        backend.PROGRAM = os.path.join(HERE, "fake_pm.py")
        cls.application = Adw.Application(application_id=app.APP_ID + ".Test",
                                          flags=Gio.ApplicationFlags.NON_UNIQUE)
        cls.application.register(None)

    def open(self, **script):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.script = os.path.join(self.directory.name, "script.json")
        with open(self.script, "w") as f:
            json.dump(script, f)
        os.environ["FAKE_PM_SCRIPT"] = self.script
        path = os.path.join(self.directory.name, "a file $(x) 'q'.flatpakref")
        self.window = app.Window(self.application, Gio.File.new_for_path(path))
        self.path = path
        self.window.present()
        self.addCleanup(self.window.destroy)

    def until(self, condition, what):
        deadline = time.monotonic() + 10
        while not condition():
            self.assertLess(time.monotonic(), deadline, f"timed out waiting for {what}; on {self.window.screen}")
            GLib.MainContext.default().iteration(False)
            time.sleep(0.005)

    def screen(self, name):
        self.until(lambda: getattr(self.window, "screen", None) == name, name)

    def text(self):
        found = []
        for widget in widgets(self.window):
            if isinstance(widget, Gtk.Label):
                found.append(widget.get_label())
        return "\n".join(found)

    def buttons(self):
        return [b.get_label() for b in widgets(self.window.actions) if isinstance(b, Gtk.Button)]

    def press(self, text):
        for widget in widgets(self.window.actions):
            if isinstance(widget, Gtk.Button) and widget.get_label() == text:
                widget.emit("clicked")
                return
        self.fail(f"no button {text}: {self.buttons()}")

    def log(self):
        with open(self.script + ".log") as f:
            return [json.loads(line) for line in f]

    def commands(self):
        return [e["command"] for e in self.log() if "command" in e]

    def runs(self):
        return [e["arguments"] for e in self.log() if "arguments" in e]

    def test_opening_only_inspects(self):
        self.open(inspect=[emit(INSPECTED)])
        self.screen("review")
        self.assertEqual(self.runs(), [["flatpakref", "inspect", self.path]])
        for shown in ("org.example.App", "https://example.org/repo/", "ABCD", "Publisher not verified"):
            self.assertIn(shown, self.text())
        self.assertEqual(self.buttons(), ["Cancel", "Continue"])

    def test_install_with_consent(self):
        self.open(inspect=[emit(INSPECTED)], install=[
            emit({"event": "resolving"}), emit(CONSENT), expect("allow_flathub"), emit(PLAN), expect("confirm"),
            emit({"event": "progress", "fraction": 0.5, "ref": "x"}), emit(DONE)])
        self.screen("review")
        self.press("Continue")
        self.screen("consent")
        self.assertIn("https://dl.flathub.org/repo/", self.text())
        self.press("Allow Flathub")
        self.screen("plan")
        for shown in ("runtime/org.example.Platform/x86_64/1", "Update from flathub",
                      "https://elsewhere.example/blob", "shared = network;", "Cancel cannot undo"):
            self.assertIn(shown, self.text())
        for title, size in (("App", 1), ("Runtimes and extensions", 1), ("Other servers", 3)):
            self.assertIn(f"{title} · {GLib.format_size(size)}", self.text())
        self.assertEqual(self.commands(), ["allow_flathub"])
        self.press("Install")
        self.screen("done")
        self.assertEqual(self.commands(), ["allow_flathub", "confirm"])
        self.assertIn(["flatpakref", "install", self.path, "--sha256", SHA], self.runs())
        self.assertEqual({e["sha256"] for e in self.log() if "command" in e}, {SHA})

    def test_partial_download_sizes_are_upper_limits(self):
        locale = {"ref": "runtime/org.example.Platform.Locale/x86_64/1", "kind": "install", "remote": "flathub",
                  "download_size": 1, "installed_size": 2, "extra_data": [], "partial": True}
        whole = dict(locale, ref="runtime/org.example.Platform/x86_64/1", partial=False)
        self.open(inspect=[emit(INSPECTED)], install=[emit(dict(PLAN, operations=[locale, whole]))])
        self.screen("review")
        self.press("Continue")
        self.screen("plan")
        self.assertIn(f"Runtimes and extensions · up to {GLib.format_size(2)}", self.text())
        subtitles = [w.get_subtitle() for w in widgets(self.window) if isinstance(w, Adw.ActionRow)]
        partial = [s for s in subtitles if "only the languages you use" in s]
        self.assertEqual(len(partial), 1)
        self.assertEqual(partial[0].count("up to "), 2)
        self.assertEqual(len([s for s in subtitles if "to download" in s and "up to" not in s]), 1)

    def test_deny_flathub(self):
        self.open(inspect=[emit(INSPECTED)], install=[
            emit(CONSENT), expect("deny_flathub"),
            emit({"event": "error", "code": "flathub_consent_denied", "message": "not allowed"})])
        self.screen("review")
        self.press("Continue")
        self.screen("consent")
        self.press("Don't Allow")
        self.screen("error")
        self.assertIn("Flathub was not allowed", self.text())

    def test_cancel_at_plan_closes(self):
        self.open(inspect=[emit(INSPECTED)], install=[emit(PLAN), expect("cancel"), emit(CANCELLED)])
        self.screen("review")
        self.press("Continue")
        self.screen("plan")
        self.press("Cancel")
        self.until(lambda: not self.window.get_visible(), "the window to close")
        self.assertEqual(self.commands(), ["cancel"])

    def test_cancel_after_install_says_what_stays(self):
        self.open(inspect=[emit(INSPECTED)], install=[
            emit(PLAN), expect("confirm"), expect("cancel"),
            emit({"event": "leftovers", "refs": ["r"], "remotes": [], "message": "flatpak uninstall r"}),
            emit(CANCELLED)])
        self.screen("review")
        self.press("Continue")
        self.screen("plan")
        self.press("Install")
        self.press("Cancel")
        self.screen("error")
        self.assertIn("flatpak uninstall r", self.text())
        self.assertIn("stays", self.text())

    def test_closing_during_install_keeps_it_running(self):
        self.open(inspect=[emit(INSPECTED)], install=[
            emit(PLAN), expect("confirm"),
            emit({"event": "progress", "fraction": 0.6, "ref": PLAN["operations"][1]["ref"]}),
            expect("finish"), emit(DONE)])
        self.screen("review")
        self.press("Continue")
        self.screen("plan")
        self.press("Install")
        self.until(lambda: "Step 2 of 2 · app/org.example.App" in self.text(), "the current install step")
        self.window.close()
        self.until(lambda: not self.window.get_visible(), "the window to hide")
        self.window.run.send("finish")  # Lets the fake finish.
        self.screen("done")
        self.assertTrue(self.window.get_visible())
        self.assertEqual(self.commands(), ["confirm", "finish"])

    def test_closing_before_install_cancels(self):
        self.open(inspect=[emit(INSPECTED)], install=[emit(PLAN), expect("confirm")])
        self.screen("review")
        self.press("Continue")
        self.screen("plan")
        self.window.close()
        self.until(lambda: self.commands(), "the command")
        self.assertEqual(self.commands(), ["cancel"])

    def test_plan_for_another_file_is_cancelled(self):
        self.open(inspect=[emit(INSPECTED)], install=[
            emit(dict(PLAN, sha256="c" * 64)), expect("confirm"), emit(DONE)])
        self.screen("review")
        self.press("Continue")
        self.screen("error")
        self.assertEqual(self.commands(), ["cancel"])

    def test_refused_file(self):
        self.open(inspect=[emit({"event": "error", "code": "unsigned", "message": "the file has no GPGKey"})])
        self.screen("error")
        self.assertIn("the file has no GPGKey", self.text())
        self.assertEqual(self.buttons(), ["Close"])

    def test_refusals_are_listed(self):
        self.open(inspect=[emit(INSPECTED)], install=[emit(
            {"event": "error", "code": "untrusted_dependency", "message": "no", "refusals": ["from a mirror"]})])
        self.screen("review")
        self.press("Continue")
        self.screen("error")
        self.assertIn("from a mirror", self.text())

    def test_backend_that_dies(self):
        for steps in ([], [{"raw": "not json"}], [{"raw": "[1]"}]):
            with self.subTest(steps=steps):
                self.open(inspect=steps)
                self.screen("error")

    def test_backend_that_cannot_start(self):
        backend.PROGRAM, real = "/nonexistent", backend.PROGRAM
        self.addCleanup(setattr, backend, "PROGRAM", real)
        self.open()
        self.screen("error")
        self.assertIn("Could not start pm", self.text())

    def test_already_installed_and_launch(self):
        self.open(inspect=[emit(dict(INSPECTED, installed=True))], launch=[
            emit({"event": "done", "result": "launched", "app_id": "org.example.App"})])
        self.screen("installed")
        self.press("Launch")
        self.until(lambda: not self.window.get_visible(), "the window to close")
        self.assertEqual(self.runs()[1], ["flatpakref", "launch", "org.example.App", "--branch", "stable"])

    def test_markup_and_control_characters_are_text(self):
        self.open(inspect=[emit(INSPECTED)], install=[emit(dict(
            PLAN, permissions={"<b>Context</b>": {"k": "<a href='x'>\u202eevil\x1b"}}))])
        self.screen("review")
        self.press("Continue")
        self.screen("plan")
        self.assertIn("<b>Context</b>", self.text())
        self.assertIn("<a href='x'>\ufffdevil\ufffd", self.text())


if __name__ == "__main__":
    Adw.init()
    unittest.main()
