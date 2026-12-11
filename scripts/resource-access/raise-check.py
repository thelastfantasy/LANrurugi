#!/usr/bin/env python3
"""A change that raises any number in baseline.toml must say why, on a
`Resource-Baseline-Raise: <reason>` line in its commit message (docs/dev/resource-access.md).

  raise-check.py MSG_FILE        commit-msg hook: the staged baseline against HEAD's
  raise-check.py --range A..B    CI: every commit in the range that touches the baseline
"""
import subprocess
import sys
import tomllib

PATH = "scripts/resource-access/baseline.toml"


def git(*args):
    return subprocess.run(["git", *args], capture_output=True, text=True)


def counts(text):
    data = tomllib.loads(text or "")
    return {(f, r): n for f, rules in data.items() for r, n in rules.items()}


def raises(before, after):
    old, new = counts(before), counts(after)
    if not old:
        return []  # the first baseline records whatever exists
    return [(k, old.get(k, 0), n) for k, n in new.items() if n > old.get(k, 0)]


def explained(message):
    return any(line.startswith("Resource-Baseline-Raise:") and line.split(":", 1)[1].strip()
               for line in message.splitlines())


def report(raised, where=""):
    for (f, r), was, now in raised:
        print(f"{where}{f}: [{r}] {was} -> {now}")
    print("The resource-access baseline only shrinks. If this raise is right, say why on a "
          "`Resource-Baseline-Raise: <reason>` line in the commit message.")


def staged(message_file):
    if PATH not in git("diff", "--cached", "--name-only").stdout.split():
        return 0
    before = git("show", f"HEAD:{PATH}")
    raised = raises(before.stdout if before.returncode == 0 else "", git("show", f":{PATH}").stdout)
    if not raised or explained(open(message_file, encoding="utf-8").read()):
        return 0
    report(raised)
    return 1


def commit_range(spec):
    # Merge commits (a PR's test merge included) only carry raises their parents already made.
    listed = git("rev-list", "--reverse", "--no-merges", spec, "--", PATH)
    if listed.returncode != 0:
        print(listed.stderr.strip())
        return 1
    failed = False
    for sha in listed.stdout.split():
        before = git("show", f"{sha}^:{PATH}")
        raised = raises(before.stdout if before.returncode == 0 else "", git("show", f"{sha}:{PATH}").stdout)
        if raised and not explained(git("log", "-1", "--format=%B", sha).stdout):
            report(raised, f"{sha[:10]} ")
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--range":
        sys.exit(commit_range(sys.argv[2]))
    sys.exit(staged(sys.argv[1]))
