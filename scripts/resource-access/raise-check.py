#!/usr/bin/env python3
"""commit-msg: a commit that raises any number in baseline.toml must say why, on a
`Resource-Baseline-Raise: <reason>` line (docs/dev/resource-access.md)."""
import subprocess
import sys
import tomllib

PATH = "scripts/resource-access/baseline.toml"


def counts(text):
    data = tomllib.loads(text or "")
    return {(f, r): n for f, rules in data.items() for r, n in rules.items()}


def main(message_file):
    staged = subprocess.run(["git", "diff", "--cached", "--name-only"], capture_output=True,
                            text=True).stdout.split()
    if PATH not in staged:
        return 0
    before = subprocess.run(["git", "show", f"HEAD:{PATH}"], capture_output=True, text=True)
    after = subprocess.run(["git", "show", f":{PATH}"], capture_output=True, text=True)
    old, new = counts(before.stdout if before.returncode == 0 else ""), counts(after.stdout)
    raised = [(k, old.get(k, 0), n) for k, n in new.items() if n > old.get(k, 0)]
    if not raised or not old:
        return 0
    message = open(message_file, encoding="utf-8").read()
    if any(line.startswith("Resource-Baseline-Raise:") and line.split(":", 1)[1].strip()
           for line in message.splitlines()):
        return 0
    for (f, r), was, now in raised:
        print(f"{f}: [{r}] {was} -> {now}")
    print("The resource-access baseline only shrinks. If this raise is right, say why on a "
          "`Resource-Baseline-Raise: <reason>` line in the commit message.")
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
