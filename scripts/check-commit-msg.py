#!/usr/bin/env python3
"""Rejects a commit message that breaks docs/dev/commits.md, run by lefthook's `commit-msg` hook.

The release notes (and so the app's own upgrade notice) are generated from these messages by
`scripts/release-changelog.py`, which is why the format is enforced rather than suggested.

Usage: scripts/check-commit-msg.py <path to the message file>
"""

from __future__ import annotations

import re
import sys

TYPES = ("feat", "fix", "perf", "refactor", "docs", "test", "bench", "ci", "build", "chore", "revert")
CHANGELOG_TYPES = ("upgrade", "feat", "fix", "perf", "refactor")
SUBJECT = re.compile(r"^(?P<type>[a-z]+)(?:\((?P<scope>[^)]*)\))?!?: \S")
SCOPE = re.compile(r"^[a-z0-9][a-z0-9-]*$")
#: A spec number (`029`) names a document, not a part of the program a user would recognise; it is
#: fine on a `docs` commit, but not on one the release notes show.
SPEC_NUMBER = re.compile(r"^\d+$")

#: Messages git or GitHub writes itself.
GENERATED = ("Merge ", "Revert \"", "fixup! ", "squash! ", "amend! ")


def problems(message: str) -> list[str]:
    lines = [line for line in message.splitlines() if not line.startswith("#")]
    subject = next((line for line in lines if line.strip()), "")
    if subject.startswith(GENERATED):
        return []
    found: list[str] = []
    match = SUBJECT.match(subject)
    if not match:
        return [f"标题要写成「类型(范围): 说明」，实际是：{subject!r}"]
    if match["type"] not in TYPES:
        found.append(f"类型 {match['type']!r} 不在允许的列表里：{', '.join(TYPES)}")
    scope = match["scope"]
    if scope is not None:
        parts = [part.strip() for part in scope.split(",")]
        if not scope.strip():
            found.append("括号里的范围是空的：没有范围就去掉括号")
        for part in parts:
            if part and not SCOPE.match(part):
                found.append(f"范围 {part!r} 不对：要用小写的模块名（如 reader、recycle）")
            elif SPEC_NUMBER.match(part) and match["type"] in CHANGELOG_TYPES:
                found.append(f"范围 {part!r} 是规格编号，会原样出现在更新说明里：改用模块名（如 upload、backup）")
    for line in lines:
        if not line.startswith("Changelog:"):
            continue
        value = line.split(":", 1)[1].strip()
        kind, _, text = value.partition(" ")
        if value != "none" and (kind not in CHANGELOG_TYPES or not text.strip()):
            found.append(
                f"{line!r} 不对：写成「Changelog: <{'|'.join(CHANGELOG_TYPES)}> 说明」或「Changelog: none」"
            )
    return found


def main() -> int:
    with open(sys.argv[1], encoding="utf-8") as handle:
        message = handle.read()
    found = problems(message)
    if not found:
        return 0
    print("提交消息不符合 docs/dev/commits.md：", file=sys.stderr)
    for problem in found:
        print(f"  - {problem}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
