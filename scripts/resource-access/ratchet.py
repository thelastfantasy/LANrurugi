#!/usr/bin/env python3
"""Resource-access ratchet (docs/dev/resource-access.md).

Reads `cargo clippy --message-format=json` on stdin.

  check       any warning or error other than clippy::disallowed_* fails, as `-D warnings` did;
              disallowed_* is counted per file and rule (the rule id opens the lint's reason) and
              compared with baseline.toml: more fails, fewer fails too (shrink the baseline).
  rebaseline  writes the counts to baseline.toml, refusing to raise any of them.
  keys FILE…  only the Redis key literals of the given files (pre-commit's fast pass).

Test code is not counted: files under tests/, examples/, benches/, and `#[cfg(test)] mod` blocks.
`resource-owner` opt-outs must be listed in owners.toml.
"""
import json
import pathlib
import re
import sys
import tomllib

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent
BASELINE = HERE / "baseline.toml"
OWNERS = HERE / "owners.toml"
DISALLOWED = {"clippy::disallowed_methods", "clippy::disallowed_types"}
RULE = re.compile(r"\[([a-z][a-z0-9-]*)\]")
OWNER_ATTR = re.compile(r'reason\s*=\s*"resource-owner:\s*([^"]*)"')
KEY_LITERAL = re.compile(r'"(?:LRR_|LANRURUGI_|TANK_|INDEX_)[^"]*"')
# Crates that own Redis may spell its keys; everyone else uses their constants and functions.
KEY_OWNERS = ("crates/lanrurugi-storage/", "crates/lanrurugi-search/", "crates/lanrurugi-library/")
EXCEPTION_ATTR = re.compile(r'reason\s*=\s*"resource-exception:\s*([a-z][a-z0-9-]*)\s*:')
TEST_MOD = re.compile(r"#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")


def test_ranges(src):
    """Byte ranges of `#[cfg(test)] mod x { … }` blocks (strings and char literals skipped)."""
    out = []
    for m in TEST_MOD.finditer(src):
        depth, j, in_str = 0, m.end() - 1, False
        while j < len(src):
            c = src[j]
            if in_str:
                if c == "\\":
                    j += 2
                    continue
                if c == '"':
                    in_str = False
            elif c == '"':
                in_str = True
            elif c == "'" and j + 2 < len(src) and src[j + 2] == "'":
                j += 3
                continue
            elif c == "{":
                depth += 1
            elif c == "}":
                depth -= 1
                if depth == 0:
                    out.append((m.start(), j + 1))
                    break
            j += 1
    return out


_cache = {}


def is_test_code(path, line):
    if re.search(r"(^|/)(tests|examples|benches)/", path):
        return True
    if path not in _cache:
        try:
            src = (ROOT / path).read_text()
        except OSError:
            _cache[path] = ([0], [])
        else:
            offsets = [0]
            for text in src.split("\n"):
                offsets.append(offsets[-1] + len(text) + 1)
            _cache[path] = (offsets, test_ranges(src))
    offsets, ranges = _cache[path]
    pos = offsets[min(line, len(offsets)) - 1]
    return any(a <= pos < b for a, b in ranges)


def rule_of(message):
    texts = [message.get("message", "")]
    texts += [c.get("message", "") for c in message.get("children", [])]
    for text in texts:
        m = RULE.search(text)
        if m:
            return m.group(1)
    return "unlabelled"


def read(stream):
    """(counts {(file, rule): n}, other diagnostics [rendered])."""
    counts, others, seen = {}, [], set()
    for raw in stream:
        raw = raw.strip()
        if not raw.startswith("{"):
            continue
        try:
            item = json.loads(raw)
        except json.JSONDecodeError:
            continue
        if item.get("reason") != "compiler-message":
            continue
        msg = item["message"]
        if msg.get("level") not in ("warning", "error"):
            continue
        code = (msg.get("code") or {}).get("code")
        spans = [s for s in msg.get("spans", []) if s.get("is_primary")]
        if not spans:
            # "N warnings emitted" and similar summaries.
            if re.match(r"^(\d+ warnings? emitted|aborting due)", msg.get("message", "")):
                continue
            others.append(msg.get("rendered") or msg.get("message", ""))
            continue
        span = spans[0]
        key = (span["file_name"], span["line_start"], span["column_start"], code)
        if key in seen:
            continue  # the same site seen from lib and test targets
        seen.add(key)
        if code in DISALLOWED:
            if is_test_code(span["file_name"], span["line_start"]):
                continue
            k = (span["file_name"], rule_of(msg))
            counts[k] = counts.get(k, 0) + 1
        else:
            others.append(msg.get("rendered") or msg.get("message", ""))
    return counts, others


def load_baseline():
    if not BASELINE.exists():
        return {}
    data = tomllib.loads(BASELINE.read_text())
    return {(f, r): n for f, rules in data.items() for r, n in rules.items()}


def write_baseline(counts):
    lines = [
        "# Resource-access violations per file and rule. May only shrink: run",
        "# `mise run resource-baseline` after fixing some; see docs/dev/resource-access.md.",
    ]
    by_file = {}
    for (f, r), n in sorted(counts.items()):
        if n:
            by_file.setdefault(f, {})[r] = n
    for f, rules in by_file.items():
        lines.append("")
        lines.append(f'["{f}"]')
        for r, n in rules.items():
            lines.append(f"{r} = {n}")
    BASELINE.write_text("\n".join(lines) + "\n")


def owner_problems():
    owners = tomllib.loads(OWNERS.read_text()) if OWNERS.exists() else {}
    problems = []
    for path in sorted((ROOT / "crates").rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        for m in OWNER_ATTR.finditer(path.read_text()):
            rules = [r.strip() for r in m.group(1).split(",") if r.strip()]
            allowed = owners.get(rel)
            if allowed is None:
                problems.append(f"{rel}: resource-owner opt-out not registered in owners.toml")
                continue
            for r in rules:
                if r not in allowed:
                    problems.append(f"{rel}: owns {allowed}, not `{r}` (owners.toml)")
    return problems


def add_exceptions(counts):
    """`resource-exception` opt-outs hide their site from clippy, so they are counted from the
    source: an exception is still a violation, and it is in the baseline like any other."""
    for path in sorted((ROOT / "crates").rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        src = path.read_text()
        for m in EXCEPTION_ATTR.finditer(src):
            line = src.count("\n", 0, m.start()) + 1
            if is_test_code(rel, line):
                continue
            k = (rel, m.group(1))
            counts[k] = counts.get(k, 0) + 1


def key_literals(paths=None):
    """`key-literal` counts per file, from the source: clippy cannot see inside strings."""
    counts = {}
    files = paths if paths is not None else [
        p.relative_to(ROOT).as_posix() for p in sorted((ROOT / "crates").rglob("*.rs"))
    ]
    for rel in files:
        if not rel.endswith(".rs") or rel.startswith(KEY_OWNERS):
            continue
        try:
            src = (ROOT / rel).read_text()
        except OSError:
            continue
        for number, text in enumerate(src.split("\n"), start=1):
            if text.lstrip().startswith("//") or is_test_code(rel, number):
                continue
            n = len(KEY_LITERAL.findall(text))
            if n:
                counts[(rel, "key-literal")] = counts.get((rel, "key-literal"), 0) + n
    return counts


def keys_only(paths):
    """Pre-commit's fast pass: just the key-literal counts of the given files."""
    counts = key_literals(paths)
    baseline = load_baseline()
    failed = False
    for (f, r), have in sorted(counts.items()):
        allowed = baseline.get((f, r), 0)
        if have > allowed:
            print(f"{f}: [key-literal] {have} > baseline {allowed} — use the keys modules' "
                  "constants (docs/dev/resource-access.md#key-literal)")
            failed = True
    return 1 if failed else 0


def check(stream):
    counts, others = read(stream)
    add_exceptions(counts)
    counts.update(key_literals())
    failed = False
    for text in others:
        sys.stdout.write(text if text.endswith("\n") else text + "\n")
        failed = True
    baseline = load_baseline()
    for key in sorted(set(counts) | set(baseline)):
        have, allowed = counts.get(key, 0), baseline.get(key, 0)
        f, r = key
        if have > allowed:
            print(f"{f}: [{r}] {have} > baseline {allowed} — see docs/dev/resource-access.md#{r}")
            failed = True
        elif have < allowed:
            print(f"{f}: [{r}] {have} < baseline {allowed} — run `mise run resource-baseline`")
            failed = True
    for p in owner_problems():
        print(p)
        failed = True
    if failed:
        print("resource-access ratchet: FAILED")
        return 1
    return 0


def rebaseline(stream):
    counts, others = read(stream)
    add_exceptions(counts)
    counts.update(key_literals())
    if others:
        for text in others:
            sys.stdout.write(text if text.endswith("\n") else text + "\n")
        print("fix the other warnings first")
        return 1
    baseline = load_baseline()
    # The very first baseline (no entries yet) records whatever exists.
    first = not baseline and "--init" in sys.argv
    raised = [] if first else [
        (k, counts[k], baseline.get(k, 0)) for k in counts if counts[k] > baseline.get(k, 0)
    ]
    if raised:
        for (f, r), have, allowed in raised:
            print(f"{f}: [{r}] {have} > {allowed}: the baseline only shrinks (edit it by hand, "
                  "with `Resource-Baseline-Raise:` in the commit message)")
        return 1
    write_baseline(counts)
    print(f"baseline: {sum(counts.values())} counted sites in {len({f for f, _ in counts})} files")
    return 0


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "check"
    if mode == "keys":
        sys.exit(keys_only(sys.argv[2:]))
    sys.exit({"check": check, "rebaseline": rebaseline}[mode](sys.stdin))
