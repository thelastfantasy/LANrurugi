#!/usr/bin/env python3
"""Pre-release checks of what the published sites say against the code (docs/dev/release.md, step 3).

  mise run release-precheck            (runs `mise run docs-api` first for the route table)

1. Environment variables the docs, homepage, compose files or .env.example name but no code reads.
2. The homepage's compose text against the docs site's install page: same mounts, same variables.
3. plugin-sdk.ts changed since the last tag while SDK_VERSION did not.
4. API operations added since the published reference, with what each identity may do under
   crates/lanrurugi-api/policy/route_policy.csv — every row is for a person to judge.

Exit 1 when 1–3 find something; 4 is always a report.
"""
import json
import pathlib
import re
import subprocess
import sys
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
PUBLISHED_OPENAPI = "https://api.lrrg.dev/openapi.json"
ENV = re.compile(r"\b(?:LANRURUGI|LRR)_[A-Z0-9_]*[A-Z0-9]\b")
# In code a name may be a prefix a key is built from (`format!("LANRURUGI_SUBSCRIPTION_{id}")`).
CODE_NAME = re.compile(r"\b(?:LANRURUGI|LRR)_[A-Z0-9_]*")
# LANraragi's own variables: the homepage reads them from a pasted LANraragi deployment.
LANRARAGI_VARS = {"LRR_DATA_DIRECTORY", "LRR_THUMB_DIRECTORY", "LRR_TEMP_DIRECTORY", "LRR_LOG_DIRECTORY"}
SUBJECTS = ["session", "token_admin", "token_guest", "guest_visitor", "anonymous"]


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True).stdout


def files(*globs):
    out = []
    for g in globs:
        out += [p for p in ROOT.glob(g) if p.is_file() and "node_modules" not in p.parts]
    return out


def check_env():
    code = set()
    for p in files("crates/**/*.rs", "scripts/*.sh", "Dockerfile*", "packaging/**/*"):
        code |= set(CODE_NAME.findall(p.read_text(errors="ignore")))
    named = {}
    for p in files("homepage/src/*", "apps/docs-site/src/content/**/*.md*", "README*.md", "compose*.yaml",
                   ".env.example", "packaging/**/*.md", "docs/architecture.md"):
        for name in ENV.findall(p.read_text(errors="ignore")):
            named.setdefault(name, set()).add(str(p.relative_to(ROOT)))
    # Redis key names share the prefix and the docs name them too (`LRR_CONFIG`,
    # `LANRURUGI_SUBSCRIPTION*`): anything code spells, or builds from that prefix, is in use.
    stale = {n: w for n, w in named.items()
             if n not in LANRARAGI_VARS and not n.startswith("LANRURUGI_TEST_")
             and not any(c.startswith(n) for c in code)}
    print("1. 文档里出现、代码不再读取的环境变量")
    for n, where in sorted(stale.items()):
        print(f"   {n}: {', '.join(sorted(where))}")
    print("   无" if not stale else "")
    return bool(stale)


def compose_facts(text):
    mounts = set(re.findall(r"^\s*- [^\n]*?:(/[^\s\"]+)\"?$", text, re.M))
    env = set(re.findall(r"^\s*- ((?:LANRURUGI|LRR)_[A-Z0-9_]+)=", text, re.M))
    return mounts, env


def check_compose():
    print("2. 首页 compose 与文档站安装页（各通道）是否一致")
    copy = (ROOT / "homepage/src/copy.mjs").read_text()
    homepage = [json.loads(m) for m in re.findall(r'"start\.compose":\s*("(?:[^"\\]|\\.)*")', copy)]
    install = (ROOT / "apps/docs-site/src/content/docs/guide/install.mdx").read_text()
    # Every channel tab (stable, beta) must match: they differ only in the image tag.
    tabs = re.findall(r'```yaml title="(stable|beta)"\n(.*?)```', install, re.S)
    if not homepage or not tabs:
        print("   读不到首页或安装页的 compose 文本，脚本需要跟着页面结构更新")
        return True
    bad = False
    for title, tab in tabs:
        want = compose_facts(tab)
        for lang, text in zip(["zh", "en", "ja"], homepage):
            got = compose_facts(text)
            if got != want:
                bad = True
                print(f"   首页 {lang}: 挂载 {sorted(got[0])} 变量 {sorted(got[1])}")
                print(f"   安装页 {title}: 挂载 {sorted(want[0])} 变量 {sorted(want[1])}")
    print("   一致" if not bad else "")
    return bad


def check_sdk(tag):
    print(f"3. SDK 版本（对比 {tag}）")
    path = "crates/lanrurugi-plugin/dispatcher/plugin-sdk.ts"
    version = lambda text: (re.search(r'SDK_VERSION = "([^"]+)"', text) or [None, None])[1]
    old, new = version(git("show", f"{tag}:{path}")), version((ROOT / path).read_text())
    changed = bool(git("diff", "--name-only", tag, "--", path).strip())
    if changed and old == new:
        print(f"   {path} 改过，但 SDK_VERSION 仍是 {new}：改了插件能用的内容就要升版本（CLAUDE.md）")
        return True
    print(f"   {old} → {new}" + ("" if changed else "（SDK 没有改动）"))
    return False


def policy():
    rules = []
    for line in (ROOT / "crates/lanrurugi-api/policy/route_policy.csv").read_text().splitlines():
        if line.startswith("p,"):
            _, sub, obj, act, eft = [x.strip() for x in line.split(",")]
            pattern = re.sub(r":[^/]+", "[^/]+", obj.replace("/*", "/.*"))
            rules.append((sub, re.compile(pattern), act, eft))
    def enforce(sub, obj, act):
        hits = [e for s, o, a, e in rules if s == sub and o.fullmatch(obj) and a in (act, "*")]
        return "allow" in hits and "deny" not in hits
    return enforce


def check_api():
    print(f"4. 相对已发布的 API 参考（{PUBLISHED_OPENAPI}）新增的接口与权限")
    local = ROOT / "apps/docs-site/public/openapi.json"
    if not local.exists():
        print("   没有 apps/docs-site/public/openapi.json，先运行 mise run docs-api")
        return
    try:
        # The site's bot protection refuses Python's default User-Agent.
        request = urllib.request.Request(PUBLISHED_OPENAPI, headers={"User-Agent": "lanrurugi-release-precheck"})
        with urllib.request.urlopen(request, timeout=20) as r:
            published = json.load(r)
    except OSError as e:
        print(f"   读不到已发布的 API 参考：{e}")
        return
    ops = lambda d: {(p, m.upper()) for p, v in d["paths"].items() for m in v
                     if m in ("get", "post", "put", "patch", "delete")}
    added = sorted(ops(json.loads(local.read_text())) - ops(published))
    removed = sorted(ops(published) - ops(json.loads(local.read_text())))
    enforce = policy()
    if added:
        print("   " + " " * 52 + " ".join(f"{s:<13}" for s in SUBJECTS))
        for path, method in added:
            obj = re.sub(r"\{[^}]+\}", "X", path)
            cells = " ".join(f"{'✓' if enforce(s, obj, method) else '·':<13}" for s in SUBJECTS)
            print(f"   {method:<7}{path:<45}{cells}")
        print("   逐行判断：访客令牌（token_guest）默认能 GET 一切，新的 GET 接口要不要禁；访客浏览")
        print("   （guest_visitor）只放行名单里的，新接口要不要放行。")
    else:
        print("   没有新增接口")
    for path, method in removed:
        print(f"   已删除：{method} {path}（检查客户端和文档里是否还在用）")


def main():
    tag = git("describe", "--tags", "--abbrev=0", "origin/main").strip() or git("describe", "--tags", "--abbrev=0").strip()
    failed = check_env()
    failed |= check_compose()
    failed |= check_sdk(tag)
    check_api()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
