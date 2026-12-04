#!/usr/bin/env python3
"""Checks a 033 upgrade against the data it started from (spec 033, quickstart §1).

Usage: compare-upgrade-033.py <source redis url> <upgraded redis url>

Both URLs point at the same instance's data: the source as it was before the upgrade (for example an
RDB copy loaded into a throwaway Redis), the other after `serve` ran the upgrade on another copy.
Reports, per archive, whether the tag set the source's comma string means under the current rules
equals the upgraded JSON; whether every other field is unchanged; and the same for bookmarks,
categories, tankoubons and stamps. Exits non-zero on any mismatch.
"""

import json
import re
import sys

import redis

ARCHIVE_ID = re.compile(r"^[0-9a-f]{40}$")
SINGLE_VALUED = ("date_added", "timestamp")


def rules(names):
    """`TagList::parse` + `keep_one_per_namespace`: empty entries go, a single-valued namespace keeps
    its highest number (the first of equals), an empty single value is dropped."""
    names = [n.strip() for n in names if n.strip()]
    kept, winners = [], {}

    def number(tag):
        try:
            return int(tag.split(":", 1)[1].strip())
        except (IndexError, ValueError):
            return None

    for tag in names:
        ns = tag.split(":", 1)[0].lower() if ":" in tag else None
        if ns in SINGLE_VALUED:
            if not tag.split(":", 1)[1].strip():
                continue
            cur = winners.get(ns)
            if cur is None or (number(tag) or 0) > (number(cur) or 0):
                winners[ns] = tag
        kept.append(tag)
    out = []
    seen_single = set()
    for tag in kept:
        ns = tag.split(":", 1)[0].lower() if ":" in tag else None
        if ns in SINGLE_VALUED:
            if ns in seen_single or tag != winners[ns]:
                continue
            seen_single.add(ns)
        out.append(tag)
    return out


def main(source_url, upgraded_url):
    src = {db: redis.Redis.from_url(f"{source_url.rstrip('/')}/{db}", decode_responses=True) for db in (0, 2)}
    new = {db: redis.Redis.from_url(f"{upgraded_url.rstrip('/')}/{db}", decode_responses=True) for db in (0, 2)}
    problems = []

    ids = sorted(k for k in src[0].scan_iter(count=5000) if ARCHIVE_ID.match(k))
    converted = 0
    for aid in ids:
        before = src[0].hgetall(aid)
        after = new[0].hgetall(aid)
        if not after:
            problems.append(f"{aid}: missing after the upgrade")
            continue
        raw = before.get("tags", "")
        if raw.lstrip().startswith("["):
            expected = [t["tag"] for t in json.loads(raw)]
            expected_manual = sorted(t["tag"] for t in json.loads(raw) if t.get("is_manual"))
        else:
            expected = rules(raw.split(","))
            expected_manual = []
            converted += 1
        got = json.loads(after.get("tags", "[]") or "[]")
        if sorted(t["tag"] for t in got) != sorted(expected):
            problems.append(f"{aid}: tags {sorted(expected)} became {sorted(t['tag'] for t in got)}")
        if sorted(t["tag"] for t in got if t.get("is_manual")) != expected_manual:
            problems.append(f"{aid}: manual marks changed")
        for field in set(before) | set(after):
            if field != "tags" and before.get(field) != after.get(field):
                problems.append(f"{aid}: field {field!r} {before.get(field)!r} -> {after.get(field)!r}")

    for key in sorted(k for k in src[0].scan_iter(match="SET_*")) + sorted(
        k for k in src[0].scan_iter(match="TANK_*")
    ):
        if src[0].type(key) == "hash" and src[0].hgetall(key) != new[0].hgetall(key):
            problems.append(f"{key}: changed")

    marks_before = src[2].hgetall("LANRURUGI_BOOKMARKS")
    names = src[2].hgetall("LANRURUGI_BOOKMARK_NAMES")
    marks_after = new[2].hgetall("LANRURUGI_BOOKMARKS")
    for field, value in marks_before.items():
        got = marks_after.get(field)
        if got is None:
            problems.append(f"bookmark {field}: missing")
            continue
        record = json.loads(got)
        if value.isdigit():
            if record.get("at") != int(value) or record.get("name") != (names.get(field) or None):
                problems.append(f"bookmark {field}: {value}/{names.get(field)} -> {got}")
        elif json.loads(value) != record:
            problems.append(f"bookmark {field}: {value} -> {got}")

    gone = [k for k in ("LRR_DUPLICATE_GROUPS", "LANRURUGI_BOOKMARK_NAMES") if new[2].exists(k)]
    if gone:
        problems.append(f"still present: {gone}")
    if not new[2].exists("LANRURUGI_UPGRADE_033"):
        problems.append("upgrade marker missing")

    print(f"archives compared: {len(ids)}, comma tags in the source: {converted}, "
          f"bookmarks: {len(marks_before)}, problems: {len(problems)}")
    for line in problems[:50]:
        print("  " + line)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:3]))
