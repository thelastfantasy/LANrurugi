"""Unit tests for ratchet.py: python3 -m unittest scripts/resource-access/test_ratchet.py"""
import io
import json
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import ratchet  # noqa: E402


def message(file, line, code, text, rule=None, level="warning"):
    children = [{"message": f"[{rule}] use the owner"}] if rule else []
    return json.dumps({
        "reason": "compiler-message",
        "message": {
            "level": level,
            "message": text,
            "code": {"code": code} if code else None,
            "spans": [{"file_name": file, "line_start": line, "column_start": 1,
                       "is_primary": True}],
            "children": children,
            "rendered": f"{file}:{line}: {text}\n",
        },
    })


class RatchetTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = pathlib.Path(self.tmp.name)
        (root / "crates/x/src").mkdir(parents=True)
        (root / "crates/x/src/lib.rs").write_text(
            "fn a() {}\nfn b() {}\n#[cfg(test)]\nmod tests {\n    fn t() {}\n}\nfn c() {}\n")
        self.patches = [
            mock.patch.object(ratchet, "ROOT", root),
            mock.patch.object(ratchet, "BASELINE", root / "baseline.toml"),
            mock.patch.object(ratchet, "OWNERS", root / "owners.toml"),
        ]
        for p in self.patches:
            p.start()
        ratchet._cache.clear()

    def tearDown(self):
        for p in self.patches:
            p.stop()
        self.tmp.cleanup()

    def run_check(self, lines):
        out = io.StringIO()
        with mock.patch("sys.stdout", out):
            code = ratchet.check(io.StringIO("\n".join(lines)))
        return code, out.getvalue()

    def test_counts_by_rule_and_skips_test_modules(self):
        counts, others = ratchet.read(io.StringIO("\n".join([
            message("crates/x/src/lib.rs", 1, "clippy::disallowed_methods", "m", "redis-conn"),
            message("crates/x/src/lib.rs", 5, "clippy::disallowed_methods", "m", "redis-conn"),
            message("crates/x/tests/it.rs", 1, "clippy::disallowed_methods", "m", "redis-conn"),
            message("crates/x/src/lib.rs", 7, "clippy::disallowed_methods", "m", "fs-write"),
        ])))
        self.assertEqual(counts, {("crates/x/src/lib.rs", "redis-conn"): 1,
                                  ("crates/x/src/lib.rs", "fs-write"): 1})
        self.assertEqual(others, [])

    def test_a_new_violation_and_any_other_warning_fail(self):
        code, out = self.run_check([
            message("crates/x/src/lib.rs", 1, "clippy::disallowed_methods", "m", "redis-conn"),
        ])
        self.assertEqual(code, 1)
        self.assertIn("1 > baseline 0", out)
        code, _ = self.run_check([message("crates/x/src/lib.rs", 2, "unused_variables", "u")])
        self.assertEqual(code, 1)

    def test_the_baseline_must_shrink_with_the_code(self):
        ratchet.BASELINE.write_text('["crates/x/src/lib.rs"]\nredis-conn = 2\n')
        code, out = self.run_check([
            message("crates/x/src/lib.rs", 1, "clippy::disallowed_methods", "m", "redis-conn"),
        ])
        self.assertEqual(code, 1)
        self.assertIn("resource-baseline", out)
        ratchet.BASELINE.write_text('["crates/x/src/lib.rs"]\nredis-conn = 1\n')
        code, _ = self.run_check([
            message("crates/x/src/lib.rs", 1, "clippy::disallowed_methods", "m", "redis-conn"),
        ])
        self.assertEqual(code, 0)

    def test_an_unregistered_owner_fails(self):
        path = ratchet.ROOT / "crates/x/src/lib.rs"
        path.write_text('#![allow(clippy::disallowed_methods, reason = "resource-owner: redis-conn")]\n')
        code, out = self.run_check([])
        self.assertEqual(code, 1)
        self.assertIn("not registered", out)
        ratchet.OWNERS.write_text('"crates/x/src/lib.rs" = ["redis-conn"]\n')
        code, _ = self.run_check([])
        self.assertEqual(code, 0)

    def test_an_exception_counts_against_the_baseline(self):
        path = ratchet.ROOT / "crates/x/src/lib.rs"
        path.write_text('#[expect(clippy::disallowed_methods, reason = "resource-exception: fs-write: why")]\nfn a() {}\n')
        code, out = self.run_check([])
        self.assertEqual(code, 1)
        self.assertIn("[fs-write] 1 > baseline 0", out)


if __name__ == "__main__":
    unittest.main()
