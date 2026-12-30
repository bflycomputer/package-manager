"""Runs `pm flatpakref` and delivers its events. See libpm/flatpakref-protocol.md."""

import json
import unicodedata

from gi.repository import Gio, GLib

TERMINAL = ("inspected", "done", "error")


PROGRAM = "/usr/bin/pm"  # Tests replace this with a fake.


def clean(value):
    """Text from a downloaded file or a repository, made safe to show."""
    return "".join("\ufffd" if unicodedata.category(c).startswith("C") and c != "\n" else c for c in str(value))


class Run:
    """One `pm flatpakref` process.

    `on_event` gets every event that is not the last one. `on_end` is called exactly once, with the
    `inspected`, `done` or `error` event, or with an `internal` error if there was none.
    """

    def __init__(self, arguments, on_event, on_end):
        self.on_event = on_event
        self.on_end = on_end
        self.ended = False
        self.process = None
        try:
            # Standard error is inherited: it is for humans and must not fill a pipe.
            self.process = Gio.Subprocess.new(
                [PROGRAM, "flatpakref", *arguments],
                Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_PIPE,
            )
        except GLib.Error as error:
            GLib.idle_add(self._fail, f"Could not start pm: {error.message}")
            return
        self.output = Gio.DataInputStream.new(self.process.get_stdout_pipe())
        self._read()

    def send(self, command, sha256=None):
        line = {"command": command}
        if sha256 is not None:
            line["sha256"] = sha256
        if self.process is None or self.ended:
            return
        try:
            stdin = self.process.get_stdin_pipe()
            stdin.write_all((json.dumps(line) + "\n").encode(), None)
            stdin.flush(None)
        except GLib.Error:
            pass  # The process is gone; the reader reports how it ended.

    def _read(self):
        self.output.read_line_async(GLib.PRIORITY_DEFAULT, None, self._line)

    def _line(self, stream, result):
        try:
            line, _ = stream.read_line_finish_utf8(result)
            if line is None:
                self._fail("pm stopped without saying how it ended.")
                return
            event = json.loads(line)
            kind = event["event"]
        except (GLib.Error, ValueError, KeyError, TypeError):
            self._fail("pm sent something that could not be read.")
            return
        if kind in TERMINAL:
            self._end(event)
            return
        self.on_event(event)
        self._read()

    def _fail(self, message):
        self._end({"event": "error", "code": "internal", "message": message})
        return False

    def _end(self, event):
        if self.ended:
            return
        self.ended = True
        if self.process is not None:
            # Closing standard input cancels a run that has not been confirmed.
            self.process.get_stdin_pipe().close(None)
            self.process.wait_async(None, None)
        self.on_end(event)
