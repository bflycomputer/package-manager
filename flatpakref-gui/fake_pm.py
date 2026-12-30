#!/usr/bin/env python3
"""Stands in for `pm` in tests.py. FAKE_PM_SCRIPT names a JSON file: {subcommand: [step, ...]}.

A step is {"emit": event}, {"expect": command} or {"raw": text}. Arguments and input are logged.
"""

import json
import os
import sys

script = os.environ["FAKE_PM_SCRIPT"]
with open(script) as f:
    steps = json.load(f)[sys.argv[2]]


def log(entry):
    with open(script + ".log", "a") as f:
        f.write(json.dumps(entry) + "\n")


log({"arguments": sys.argv[1:]})
for step in steps:
    if "emit" in step:
        print(json.dumps(step["emit"]), flush=True)
    elif "raw" in step:
        print(step["raw"], flush=True)
    else:
        line = sys.stdin.readline()
        command = json.loads(line) if line else {"command": "eof"}
        log(command)
        if command["command"] != step["expect"]:
            print(json.dumps({"event": "error", "code": "cancelled", "message": "cancelled"}), flush=True)
            sys.exit(1)
