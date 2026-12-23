#!/usr/bin/env python3
"""Rejects a commit message that breaks docs/dev/commits.md, run by lefthook's `commit-msg` hook.

The release notes (and so the app's own upgrade notice) are generated from these messages by
`scripts/release-changelog.py`, which is why the format is enforced rather than suggested.

Usage: scripts/check-commit-msg.py <path to the message file>
"""

from __future__ import annotations

import re
import subprocess
import sys

TYPES = ("feat", "fix", "perf", "refactor", "docs", "test", "bench", "ci", "build", "chore", "revert")
CHANGELOG_TYPES = ("upgrade", "feat", "fix", "perf", "refactor")
SUBJECT = re.compile(r"^(?P<type>[a-z]+)(?:\((?P<scope>[^)]*)\))?!?: \S")
SCOPE = re.compile(r"^[a-z0-9][a-z0-9-]*$")
#: A spec number (`029`) names a document, not a part of the program a user would recognise; it is
#: fine on a `docs` commit, but not on one the release notes show.
SPEC_NUMBER = re.compile(r"^\d+$")

#: `Changelog-Replace: <sha>[#<n>] <type[(scope)]|none> [text]`.
REPLACE = re.compile(
    r"^(?P<sha>[0-9a-f]{7,40})(?:#(?P<index>[1-9][0-9]*))?\s+(?P<kind>[a-z]+)(?:\((?P<scope>[^)]*)\))?(?:\s+(?P<text>.*))?$"
)
#: The type of a `Changelog:` line, with its optional own scope: `feat`, `feat(search)`.
KIND = re.compile(r"^(?P<kind>[a-z]+)(?:\((?P<scope>[^)]*)\))?$")


def scope_problem(scope: str | None, line: str) -> str | None:
    """A `Changelog:` line's own scope is one module name, shown as written."""
    if scope is None or SCOPE.match(scope.strip()) and not SPEC_NUMBER.match(scope.strip()):
        return None
    return f"{line!r}：括号里写一个小写的模块名（如 search、reader）"


def entry_count(sha: str) -> int | None:
    """How many entries `Changelog-Replace` can address in commit `sha` — its `Changelog:` lines,
    else its subject — or `None` when no such commit exists."""
    result = subprocess.run(
        ["git", "log", "-1", "--format=%B", f"{sha}^{{commit}}", "--"], capture_output=True, text=True
    )
    if result.returncode != 0:
        return None
    count = sum(1 for line in result.stdout.splitlines() if line.startswith("Changelog:"))
    return count or 1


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
        word, _, text = value.partition(" ")
        kind = KIND.match(word)
        if value != "none" and (not kind or kind["kind"] not in CHANGELOG_TYPES or not text.strip()):
            found.append(
                f"{line!r} 不对：写成「Changelog: <{'|'.join(CHANGELOG_TYPES)}>[(范围)] 说明」或「Changelog: none」"
            )
        elif value != "none" and (problem := scope_problem(kind["scope"], line)):
            found.append(problem)
    for line in lines:
        if not line.startswith("Changelog-Replace:"):
            continue
        replace = REPLACE.match(line.split(":", 1)[1].strip())
        usage = f"「Changelog-Replace: <提交哈希>#<第几条> <{'|'.join(CHANGELOG_TYPES)}>[(范围)] 新说明」或「… none」"
        if not replace or (replace["kind"] != "none" and (replace["kind"] not in CHANGELOG_TYPES or not replace["text"])):
            found.append(f"{line!r} 不对：写成{usage}")
            continue
        if problem := scope_problem(replace["scope"], line):
            found.append(problem)
            continue
        count = entry_count(replace["sha"])
        index = int(replace["index"] or 1)
        if count is None:
            found.append(f"{line!r}：找不到提交 {replace['sha']}")
        elif index > count:
            found.append(f"{line!r}：提交 {replace['sha']} 只有 {count} 条更新说明，没有第 {index} 条")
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
