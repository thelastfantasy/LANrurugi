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
        ratchet._range_problems.clear()
        ratchet._sites.clear()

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
        self.assertIn("(lines 1)", out)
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
        # --force-warn makes clippy report the site under its `expect`.
        path = ratchet.ROOT / "crates/x/src/lib.rs"
        path.write_text('#[expect(clippy::disallowed_methods, reason = "resource-exception: fs-write: why")]\nfn a() {}\n')
        code, out = self.run_check([
            message("crates/x/src/lib.rs", 2, "clippy::disallowed_methods", "m", "fs-write"),
        ])
        self.assertEqual(code, 1)
        self.assertIn("[fs-write] 1 > baseline 0", out)

    def test_an_owner_skips_only_its_own_rules_in_its_own_scope(self):
        ratchet.OWNERS.write_text('"crates/x/src/lib.rs" = ["redis-conn"]\n'
                                  '"crates/y/src/repo.rs" = ["library-write"]\n')
        counts, _ = ratchet.read(io.StringIO("\n".join([
            message("crates/x/src/deep/m.rs", 1, "clippy::disallowed_methods", "m", "redis-conn"),
            message("crates/x/src/deep/m.rs", 2, "clippy::disallowed_methods", "m", "library-write"),
            message("crates/x/src/main.rs", 1, "clippy::disallowed_methods", "m", "redis-conn"),
            message("crates/y/src/repo.rs", 1, "clippy::disallowed_methods", "m", "library-write"),
            message("crates/y/src/repo/sub.rs", 1, "clippy::disallowed_methods", "m", "library-write"),
            message("crates/y/src/other.rs", 1, "clippy::disallowed_methods", "m", "library-write"),
        ])))
        self.assertEqual(counts, {("crates/x/src/deep/m.rs", "library-write"): 1,
                                  ("crates/x/src/main.rs", "redis-conn"): 1,
                                  ("crates/y/src/other.rs", "library-write"): 1})

    def test_braces_in_comments_and_raw_strings_do_not_move_a_test_module(self):
        src = ("#[cfg(test)]\nmod tests {\n    // {\n    const S: &str = r#\"{\"#;\n"
               "    const C: char = '{';\n    fn t<'a>(_: &'a str) {}\n}\nfn prod() {}\n")
        ranges, problems = ratchet.test_ranges(src)
        self.assertEqual(problems, [])
        self.assertEqual(src[ranges[0][1]:], "\nfn prod() {}\n")

    def test_an_unreadable_test_module_fails_instead_of_exempting_code(self):
        (ratchet.ROOT / "crates/x/src/lib.rs").write_text(
            "#[cfg(test)]\nmod tests {\n    fn t() {}\n    } fn prod() {}\n")
        code, out = self.run_check([
            message("crates/x/src/lib.rs", 4, "clippy::disallowed_methods", "m", "redis-conn"),
        ])
        self.assertEqual(code, 1)
        self.assertIn("plainly formatted", out)

if __name__ == "__main__":
    unittest.main()
