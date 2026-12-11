#!/usr/bin/env python3
"""Resource-access ratchet (docs/dev/resource-access.md).

Reads `cargo clippy --message-format=json` on stdin.

  check       any warning or error other than clippy::disallowed_* fails, as `-D warnings` did;
              disallowed_* is counted per file and rule (the rule id opens the lint's reason) and
              compared with baseline.toml: more fails, fewer fails too (shrink the baseline).
  rebaseline  writes the counts to baseline.toml, refusing to raise any of them.
  keys FILE…  only the Redis key literals of the given files (pre-commit's fast pass).

Test code is not counted: files under tests/, examples/, benches/, and `#[cfg(test)] mod` blocks.
`resource-owner` opt-outs must be listed in owners.toml. Clippy runs with `--force-warn` for the
disallowed_* lints, so it reports sites under an owner's `allow` and a `resource-exception`
`expect` too: a site is skipped only when an owner of its file owns that site's rule.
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
TEST_MOD = re.compile(r"#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
RAW_STRING = re.compile(r'b?r(#*)"')
CHAR_LITERAL = re.compile(r"b?'(?:[^'\\\n]|\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.))'")


def _skip_literal(src, j):
    """If a comment, string or char literal starts at `j`, the index just past it; else None."""
    if src.startswith("//", j):
        end = src.find("\n", j)
        return len(src) if end < 0 else end
    if src.startswith("/*", j):
        depth, k = 0, j
        while k < len(src):
            if src.startswith("/*", k):
                depth, k = depth + 1, k + 2
            elif src.startswith("*/", k):
                depth, k = depth - 1, k + 2
                if depth == 0:
                    return k
            else:
                k += 1
        return len(src)
    raw = RAW_STRING.match(src, j)
    if raw and (j == 0 or not (src[j - 1].isalnum() or src[j - 1] == "_")):
        close = '"' + raw.group(1)
        end = src.find(close, raw.end())
        return len(src) if end < 0 else end + len(close)
    if src[j] == '"':
        k = j + 1
        while k < len(src):
            if src[k] == "\\":
                k += 2
                continue
            if src[k] == '"':
                return k + 1
            k += 1
        return len(src)
    if src[j] == "'":
        char = CHAR_LITERAL.match(src, j)
        if char:
            return char.end()
    return None


def test_ranges(src):
    """Byte ranges of `#[cfg(test)] mod x { … }` blocks, and problems: a block whose closing brace
    is not alone at the attribute's indentation is reported rather than guessed, since a range
    that ends too late would silently exempt production code."""
    out, problems = [], []
    for m in TEST_MOD.finditer(src):
        line_start = src.rfind("\n", 0, m.start()) + 1
        indent = m.start() - line_start
        depth, j, end = 0, m.end() - 1, None
        while j < len(src):
            skipped = _skip_literal(src, j)
            if skipped is not None:
                j = skipped
                continue
            c = src[j]
            if c == "{":
                depth += 1
            elif c == "}":
                depth -= 1
                if depth == 0:
                    end = j
                    break
            j += 1
        line = src.count("\n", 0, m.start()) + 1
        if end is None:
            problems.append((line, "test module never closes"))
            continue
        close_start = src.rfind("\n", 0, end) + 1
        close_end = src.find("\n", end)
        close_line = src[close_start:len(src) if close_end < 0 else close_end]
        if close_line.strip() != "}" or end - close_start != indent:
            problems.append((line, f"test module seems to close at line {src.count(chr(10), 0, end) + 1}, "
                                   "not on a line of its own at the attribute's indentation"))
            continue
        out.append((m.start(), end + 1))
    return out, problems


_cache = {}
# (file, rule) -> lines of the counted clippy sites, for pointing at a raise.
_sites = {}
# (file, line, what) for test modules whose extent could not be read reliably.
_range_problems = []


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
            ranges, problems = test_ranges(src)
            _range_problems.extend((path, line, what) for line, what in problems)
            _cache[path] = (offsets, ranges)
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


def owner_scopes():
    """[(file prefix, excluded prefixes, rules)]: what each owners.toml entry's opt-out covers. A
    crate root's inner attribute covers its crate (not the binaries beside it); a module file's
    covers the file and its submodule directory."""
    owners = tomllib.loads(OWNERS.read_text()) if OWNERS.exists() else {}
    scopes = []
    for path, rules in owners.items():
        p = pathlib.PurePosixPath(path)
        if p.name == "lib.rs":
            scopes.append((f"{p.parent}/", (f"{p.parent}/main.rs", f"{p.parent}/bin/"), set(rules)))
        elif p.name in ("main.rs", "mod.rs"):
            scopes.append((f"{p.parent}/", (), set(rules)))
        else:
            scopes.append((path, (), set(rules)))
            scopes.append((f"{p.with_suffix('')}/", (), set(rules)))
    return scopes


def owned(scopes, path, rule):
    return any(
        (path == prefix or (prefix.endswith("/") and path.startswith(prefix)))
        and not path.startswith(excluded)
        and rule in rules
        for prefix, excluded, rules in scopes
    )


def read(stream):
    """(counts {(file, rule): n}, other diagnostics [rendered])."""
    counts, others, seen = {}, [], set()
    scopes = owner_scopes()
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
            rule = rule_of(msg)
            if owned(scopes, span["file_name"], rule):
                continue
            k = (span["file_name"], rule)
            counts[k] = counts.get(k, 0) + 1
            _sites.setdefault(k, []).append(span["line_start"])
        else:
            others.append(msg.get("rendered") or msg.get("message", ""))
    return counts, others


def where(key):
    lines = sorted(_sites.get(key, []))
    return f" (lines {', '.join(map(str, lines))})" if lines else ""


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
            print(f"{f}: [{r}] {have} > baseline {allowed} — see docs/dev/resource-access.md#{r}"
                  f"{where(key)}")
            failed = True
        elif have < allowed:
            print(f"{f}: [{r}] {have} < baseline {allowed} — run `mise run resource-baseline`")
            failed = True
    for p in owner_problems():
        print(p)
        failed = True
    for f, line, what in _range_problems:
        print(f"{f}:{line}: {what} — keep `#[cfg(test)] mod` blocks plainly formatted")
        failed = True
    if failed:
        print("resource-access ratchet: FAILED")
        return 1
    return 0


def rebaseline(stream):
    counts, others = read(stream)
    counts.update(key_literals())
    for f, line, what in _range_problems:
        others.append(f"{f}:{line}: {what}")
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
                  f"with `Resource-Baseline-Raise:` in the commit message){where((f, r))}")
        return 1
    write_baseline(counts)
    print(f"baseline: {sum(counts.values())} counted sites in {len({f for f, _ in counts})} files")
    return 0


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "check"
    if mode == "keys":
        sys.exit(keys_only(sys.argv[2:]))
    sys.exit({"check": check, "rebaseline": rebaseline}[mode](sys.stdin))
