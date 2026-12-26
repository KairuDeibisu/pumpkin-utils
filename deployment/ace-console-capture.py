#!/usr/bin/env python3
"""Return Pumpkin console feedback to Ace SRV without modifying Pumpkin."""

import json
import os
from pathlib import Path
import pwd
import re
import subprocess
import time

REPLIES = Path("/var/lib/pumpkin/server/plugins/data/ace-srv/console-replies")
MARKER = re.compile(r"ACE_CONSOLE_(BEGIN|END) ([0-9a-f]{32})")
ANSI = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")
LOG_PREFIX = re.compile(r"^\d\d:\d\d:\d\d\s+(?:TRACE|DEBUG|INFO|WARN|ERROR)\b")
PUMPKIN = pwd.getpwnam("pumpkin")


def message(entry):
    value = entry.get("MESSAGE", "")
    if isinstance(value, list):
        value = bytes(value).decode("utf-8", "replace")
    return ANSI.sub("", value).strip("\r\n")


def publish(identity, lines):
    REPLIES.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.chown(REPLIES, PUMPKIN.pw_uid, PUMPKIN.pw_gid)
    target = REPLIES / f"{identity}.txt"
    temporary = REPLIES / f".{identity}.tmp"
    content = "\n".join(lines).strip()[:8192]
    with temporary.open("w", encoding="utf-8") as stream:
        stream.write(content)
    os.chown(temporary, PUMPKIN.pw_uid, PUMPKIN.pw_gid)
    os.chmod(temporary, 0o600)
    temporary.replace(target)


def follow():
    active = {}
    with subprocess.Popen(
        ["journalctl", "--follow", "--no-pager", "--unit=pumpkin.service", "--lines=0", "--output=json"],
        stdout=subprocess.PIPE,
        text=True,
        bufsize=1,
    ) as journal:
        for raw in journal.stdout:
            try:
                line = message(json.loads(raw))
            except (ValueError, TypeError):
                continue
            match = MARKER.search(line)
            if match:
                operation, identity = match.groups()
                if operation == "BEGIN":
                    active[identity] = []
                elif identity in active:
                    publish(identity, active.pop(identity))
                continue
            if active and line and not LOG_PREFIX.match(line):
                for lines in active.values():
                    if sum(map(len, lines)) < 8192:
                        lines.append(line)


if __name__ == "__main__":
    while True:
        follow()
        time.sleep(1)
