#!/usr/bin/python3
"""Installs a downloaded .flatpakref: review the file, review the plan, install."""

import os
import sys

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gio, GLib, Gtk  # noqa: E402

from backend import Run, clean  # noqa: E402

APP_ID = "so.butterfly.pond.FlatpakRef"

ERROR_TITLES = {
    "cancelled": "Installation cancelled",
    "timeout": "No answer in time",
    "busy": "Another installation is running",
    "flathub_consent_denied": "Flathub was not allowed",
    "untrusted_dependency": "A dependency is not from a trusted source",
    "dependency_check_failed": "Dependencies could not be checked",
    "launch_failed": "The app did not start",
}


def label(text, *classes, selectable=False):
    widget = Gtk.Label(label=text, wrap=True, xalign=0, selectable=selectable)
    widget.set_wrap_mode(2)  # Pango.WrapMode.WORD_CHAR: long URLs and IDs must not widen the window.
    for name in classes:
        widget.add_css_class(name)
    return widget


def row(title, subtitle=""):
    # Titles and subtitles can come from the file or the repository, so never read them as markup.
    widget = Adw.ActionRow(use_markup=False)
    widget.set_title(clean(title))
    widget.set_subtitle(clean(subtitle))
    widget.set_subtitle_selectable(True)
    return widget


def group(title, rows=(), description=None):
    """`title` and `description` are markup: pass fixed text only."""
    widget = Adw.PreferencesGroup(title=title)
    if description:
        widget.set_description(description)
    for child in rows:
        widget.add(child)
    return widget


class Window(Adw.ApplicationWindow):
    def __init__(self, application, file):
        super().__init__(application=application, title="Install App", default_width=560, default_height=640)
        self.path = file.get_path()
        self.info = None
        self.run = None
        self.confirmed = False
        self.cancelling = False
        self.leftovers = []

        self.view = Adw.ToolbarView()
        self.view.add_top_bar(Adw.HeaderBar())
        self.actions = Gtk.Box(spacing=12, halign=Gtk.Align.END, margin_top=12, margin_bottom=12,
                               margin_start=12, margin_end=12)
        self.view.add_bottom_bar(self.actions)
        self.set_content(self.view)
        self.connect("close-request", self._close_requested)

        if self.path is None:
            self.failed({"message": "Copy the file to this computer, then open it."})
            return
        self.busy("Reading the file…")
        self.run = Run(["inspect", self.path], lambda event: None, self.inspected)

    # ------------------------------------------------------------ layout

    def show_screen(self, name, heading, groups=(), buttons=(), extra=None):
        """`buttons` are (label, action, style class or None)."""
        self.screen = name
        page = Adw.PreferencesPage()
        top = Adw.PreferencesGroup()
        top.add(label(heading, "title-2"))
        if extra is not None:
            top.add(extra)
        page.add(top)
        if self.leftovers and name != "review":
            page.add(self.leftover_group())
        for child in groups:
            page.add(child)
        self.view.set_content(page)

        while child := self.actions.get_first_child():
            self.actions.remove(child)
        focus = None
        for text, action, style in buttons:
            button = Gtk.Button(label=text)
            if style:
                button.add_css_class(style)
            button.connect("clicked", lambda _, act=action: act())
            self.actions.append(button)
            focus = focus or button
        if focus:
            # The first button is always the one that changes nothing.
            focus.grab_focus()

    def busy(self, text, buttons=()):
        spinner = Gtk.Spinner(spinning=True, height_request=32, margin_top=24)
        self.show_screen("busy", text, buttons=buttons or [("Close", self.close, None)], extra=spinner)

    def leftover_group(self):
        messages = [label(clean(item.get("message", "")), selectable=True) for item in self.leftovers]
        return group("Left installed by an unfinished installation", messages)

    # ------------------------------------------------------------ review

    def inspected(self, event):
        if event["event"] != "inspected":
            self.failed(event)
            return
        self.info = event
        if event.get("installed"):
            self.show_screen("installed", "This app is already installed", [self.identity()],
                             [("Close", self.close, None), ("Launch", self.launch, "suggested-action")])
            return
        groups = [self.identity()]
        if event.get("in_catalog"):
            groups.append(group("Check before continuing", [row(
                "Pond's catalog has an app with this ID",
                "This file may install a different build. Install it from the catalog unless you trust this source.")]))
        self.show_screen(
            "review", "Install an app from this file?", groups,
            [("Cancel", self.close, None), ("Continue", self.resolve, "suggested-action")],
            label("No app or remote has been added yet. Continue looks up what would be installed "
                  "and may add a source to your user installation."))

    def identity(self):
        info = self.info
        return group("From the file", [
            row("App ID", info["app_id"]),
            row("Branch", info["branch"]),
            row("Source", info["url"]),
            row("Signing key fingerprint", info["key_fingerprint"]),
            row("Publisher not verified", "The signature only shows that the download matches the key in this file."),
        ])

    # ------------------------------------------------------------ install

    def resolve(self):
        self.busy("Looking up what would be installed…", [("Cancel", self.cancel, None)])
        self.run = Run(["install", self.path, "--sha256", self.info["sha256"]], self.event, self.ended)

    def answer(self, command):
        self.run.send(command, self.info["sha256"])

    def cancel(self):
        self.cancelling = True
        self.run.send("cancel")
        self.busy("Cancelling…")

    def event(self, event):
        kind = event["event"]
        if kind == "leftovers":
            self.leftovers.append(event)
            return
        if self.cancelling:
            return
        if kind in ("flathub_consent_required", "plan") and event.get("sha256") != self.info["sha256"]:
            self.run.send("cancel")
            return
        if kind == "flathub_consent_required":
            self.consent(event)
        elif kind == "plan":
            self.plan(event)
        elif kind == "progress" and self.confirmed:
            self.bar.set_fraction(min(max(float(event.get("fraction", 0)), 0), 1))
            ref = clean(event.get("ref", ""))
            step = self.steps.get(ref)
            self.current.set_label(f"Step {step} of {self.step_count} · {ref}" if step else ref)

    def consent(self, event):
        def allow():
            self.busy("Looking up what would be installed…", [("Cancel", self.cancel, None)])
            self.answer("allow_flathub")

        def deny():
            self.busy("Cancelling…")
            self.answer("deny_flathub")

        self.show_screen(
            "consent", "Allow Flathub?",
            [group("Source to add", [row("Name", event["name"]), row("Address", event["url"])])],
            [("Don't Allow", deny, None), ("Allow Flathub", allow, "suggested-action")],
            label("This app needs a runtime from Flathub. Allowing it adds Flathub as a source for your user."))

    def plan(self, event):
        kinds = {"install": "Install", "update": "Update"}
        operations = []
        downloads = []
        for operation in event["operations"]:
            limit = "up to " if operation.get("partial") else ""
            note = " (only the languages you use)" if limit and ".Locale/" in operation["ref"] else ""
            operations.append(row(
                operation["ref"],
                f"{kinds.get(operation['kind'], operation['kind'])} from {operation['remote']} · "
                f"{limit}{GLib.format_size(operation['download_size'])} to download, "
                f"{limit}{GLib.format_size(operation['installed_size'])} installed{note}"))
            for source in operation.get("extra_data", ()):
                downloads.append(row(
                    source["name"],
                    f"{source['url']}\n{GLib.format_size(source['size'])} · SHA-256 {source['sha256']}\n"
                    f"For {operation['ref']}"))
        self.steps = {op["ref"]: index for index, op in enumerate(event["operations"], 1)}
        self.step_count = len(operations)
        summary = []
        for prefix, title in (("app/", "App"), ("runtime/", "Runtimes and extensions")):
            items = [op for op in event["operations"] if op["ref"].startswith(prefix)]
            if items:
                size = sum(op["download_size"] for op in items)
                limit = "up to " if any(op.get("partial") for op in items) else ""
                summary.append(f"{title} · {limit}{GLib.format_size(size)}")
        if downloads:
            size = sum(src["size"] for op in event["operations"] for src in op.get("extra_data", ()))
            summary.append(f"Other servers · {GLib.format_size(size)}")
        if any(op["ref"].startswith("runtime/") for op in event["operations"]):
            summary.append("The first install can take longer. Other apps can reuse the same runtime.")
        groups = [group("Estimated downloads", [label(line) for line in summary]), group("Changes", operations)]
        if downloads:
            groups.append(group("Also downloaded from other servers", downloads,
                                "Not included in the sizes above. The server can redirect these downloads."))
        permissions = [row(name, "\n".join(f"{key} = {value}" for key, value in entries.items()))
                       for name, entries in event["permissions"].items()]
        groups.append(group("Permissions the app asks for",
                            permissions or [row("None listed")]))

        def install():
            self.confirmed = True
            self.installing()
            self.answer("confirm")

        self.show_screen(
            "plan", "Review the installation", groups,
            [("Cancel", self.cancel, None), ("Install", install, "suggested-action")],
            label("Cancel cannot undo completed operations. Anything already installed or updated stays."))

    def installing(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.bar = Gtk.ProgressBar()
        self.current = label("", "dim-label")
        box.append(self.bar)
        box.append(self.current)
        box.append(label("Closing this window does not stop the installation. The window returns when it ends."))
        self.show_screen("progress", "Installing…", buttons=[("Cancel", self.cancel, "destructive-action")],
                         extra=box)

    def ended(self, event):
        was_confirmed, self.confirmed = self.confirmed, False
        if event["event"] == "done":
            heading = "Already installed" if event.get("result") == "already_installed" else "Installed"
            self.show_screen("done", heading, [self.identity()],
                             [("Close", self.close, None), ("Launch", self.launch, "suggested-action")])
        elif event.get("code") == "cancelled" and self.cancelling and not self.leftovers and not was_confirmed:
            self.destroy()
            return
        elif event.get("code") == "cancelled" and was_confirmed:
            self.show_screen(
                "error", ERROR_TITLES["cancelled"], buttons=[("Close", self.close, None)],
                extra=label("Anything already installed or updated before you cancelled stays."))
        else:
            self.failed(event)
        if not self.get_visible():
            self.present()

    # ------------------------------------------------------------ results

    def failed(self, event):
        groups = []
        refusals = event.get("refusals") or []
        if refusals:
            groups.append(group("Reasons", [label(clean(text), selectable=True) for text in refusals]))
        self.show_screen("error", ERROR_TITLES.get(event.get("code"), "Could not install"), groups,
                         [("Close", self.close, None)],
                         label(clean(event.get("message", "Unknown error")), selectable=True))

    def launch(self):
        def ended(event):
            if event["event"] == "done":
                self.destroy()
            else:
                self.failed(event)

        self.busy("Starting…")
        self.run = Run(["launch", self.info["app_id"], "--branch", self.info["branch"]], lambda event: None, ended)

    def _close_requested(self, _):
        if self.confirmed:
            # Keep reading so that the result, and anything left over, is still shown.
            self.set_visible(False)
            return True
        if self.run is not None:
            # A record that could not be delivered is kept and shown by the next installation.
            self.run.send("cancel")
        return False


class Application(Adw.Application):
    def __init__(self):
        super().__init__(application_id=APP_ID,
                         flags=Gio.ApplicationFlags.HANDLES_OPEN | Gio.ApplicationFlags.NON_UNIQUE)

    def do_open(self, files, count, hint):
        Window(self, files[0]).present()

    def do_activate(self):
        dialog = Gtk.FileDialog(title="Open a .flatpakref file")
        only = Gtk.FileFilter(name="Flatpak app references")
        only.add_mime_type("application/vnd.flatpak.ref")
        only.add_suffix("flatpakref")
        filters = Gio.ListStore.new(Gtk.FileFilter)
        filters.append(only)
        dialog.set_filters(filters)
        self.hold()

        def chosen(dialog, result):
            try:
                Window(self, dialog.open_finish(result)).present()
            except GLib.Error:
                pass  # Dismissed.
            self.release()

        dialog.open(None, None, chosen)


if __name__ == "__main__":
    os.umask(0o022)
    sys.exit(Application().run(sys.argv))
