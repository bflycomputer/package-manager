"""Questions and answers on standard input. Loaded by harness.py."""


class Asking:
    """The test process that asks two questions on its standard input and output."""
    def __init__(self, c):
        self.p = subprocess.Popen(
            [UNIT, "--exact", "flatpakref::session::tests::asks_two_questions_on_standard_input", "--ignored", "--nocapture"],
            env={**c.env, "POND_PM_SANDBOX": "1"}, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, text=True)

    def line(self, command, digest="digest"):
        return json.dumps({"command": command, "sha256": digest}) + "\n"

    def send(self, text):
        self.p.stdin.write(text)
        self.p.stdin.flush()

    def until(self, name):
        for line in self.p.stdout:
            if line.startswith("{") and (event := json.loads(line))["event"] == name:
                return event
        return {}

    def finish(self):
        self.p.communicate(timeout=60)


@case("lib: session")
def session_answers():
    c = Case("session", "an answer counts only for the question it follows")
    s = Asking(c)
    s.until("first")
    s.send(s.line("allow"))
    said = s.until("answer")
    s.until("second")
    s.send(s.line("confirm"))
    c.check("each question takes its answer", said.get("yes") is True and s.until("answer").get("yes") is True)
    s.finish()
    s = Asking(c)
    s.until("first")
    s.send(s.line("allow").rstrip("\n").ljust(4095) + "\n" + s.line("confirm"))
    s.until("answer")
    s.until("second")
    s.p.stdin.close()
    c.check("a confirm sent before its question is not accepted", s.until("answer").get("code") == "cancelled")
    s.p.wait(timeout=60)
    s = Asking(c)
    s.until("first")
    half = s.line("confirm")
    s.send(s.line("allow") + half[:10])
    s.until("second")
    s.send(half[10:])
    s.p.stdin.close()
    c.check("a confirm begun before its question is not accepted", s.until("answer") and s.until("answer").get("yes") is not True)
    s.p.wait(timeout=60)
    s = Asking(c)
    s.until("first")
    s.send(s.line("allow", "other"))
    c.check("an answer for another file: file_changed", s.until("answer").get("code") == "file_changed")
    s.finish()


@case("lib: session")
def session_floods():
    c = Case("session-flood", "input that never ends, with and without newlines")
    for label, source in (("endless line", ["cat", "/dev/zero"]), ("endless lines", ["yes"])):
        feed = subprocess.Popen(source, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        p = subprocess.Popen(
            [UNIT, "--exact", "flatpakref::session::tests::asks_two_questions_on_standard_input", "--ignored", "--nocapture"],
            env={**c.env, "POND_PM_SANDBOX": "1"}, stdin=feed.stdout, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            text=True, preexec_fn=limit_memory)
        try:
            out = p.communicate(timeout=20)[0]
        except subprocess.TimeoutExpired:
            p.kill()
            out = ""
        feed.kill()
        c.check(f"{label}: usage", '"code":"usage"' in out)
