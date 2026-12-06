# Implementation Plan: 共用页面指纹库 + 书签/图章/进度的三级重定位

**Branch**: `feat/435-page-relocate` | **Date**: 2026-12-03 | **Spec**: [spec.md](./spec.md)

## Summary

两件事，一条依赖链：

1. `lanrurugi-scanner::fingerprints` —— 每档案一份、落在 `<thumb_dir>/fingerprints/<ab>/<id>.json` 的页面指纹（名 / 字节数 / CRC32 / SHA-1 / 感知哈希），按文件长度 + mtime 识别失效。第一层零解压（zip 中央目录），SHA-1 和感知哈希按需算、算过即存。入库后异步补第一层，删档案时删文件，另有一个可停的全库补算任务。
2. #435：`lanrurugi-api::page_relocate`（纯函数 `relocate` + 薄 I/O）取代 `revision_carryover` 里的 `map_page`/`keys_for`；书签值改成 `{"at","name","anchor"}` JSON（Lua 脚本做原子读改写），图章哈希新增 `anchor` 字段；启动时一次性把旧书签转成新格式（先备份、删名字表），启动后后台自动给书签和图章补一次页身份；替换报告进入"替换"活动记录。

## Technical Context

**Language/Version**: Rust 2024（workspace），TypeScript/React 19（仅设置页两个按钮）
**Primary Dependencies**: `zip`（中央目录）、libarchive 包装（头部遍历）、`sha1`、`lanrurugi-imgcompare::alignment::hash_page`（感知哈希）、`deadpool_redis`/`redis::Script`
**Storage**: Redis `config` 库（书签）；磁盘 JSON（指纹）
**Testing**: `cargo test`（`mise run check-crate` / `test-crate`），`relocate` 全部纯函数单测；Redis 相关测试沿用 `LANRURUGI_TEST_REDIS_URL` 跳过约定
**Target Platform**: Linux 容器 / 原生包（015）
**Performance Goals**: 替换一个带 1 个书签的千页档案只解压与锚同尺寸的页；第一层零解压
**Constraints**: 后台补算 ≤ 30% 核心 + `LoadThrottle`；指纹不常驻内存
**Scale/Scope**: NAS 实测 8 823 档案 / 约 150 万页

## Constitution Check

| 原则 | 结论 |
|---|---|
| I 数据连续性 | 书签为 LANrurugi 自有键；新版本启动时自动一次性转换（先备份），无需手动步骤。✅ |
| II API 契约 | `GET /bookmarks` 返回形状不变；新增两个 `/database/*` 端点与活动记录里的可选字段，纯增量。✅ |
| III 资源 | 补算任务 rayon 池 `precompute_worker_budget()`，`LoadThrottle` 退让；单档案按需计算在 `spawn_blocking`。写书签走 Lua 原子脚本，不需要 `update` 锁（书签不是 repository 记录）。✅ |
| IV 插件 | 不涉及。✅ |
| VI 范围 | #425/#433/#434 不接入，只留 API。✅ |

无违规，复查（设计后）同上。

## Project Structure

### Documentation (this feature)

```text
specs/031-page-fingerprints-relocate/
├── plan.md  research.md  data-model.md  quickstart.md
├── contracts/http.md
└── tasks.md
```

### Source Code

```text
crates/lanrurugi-scanner/src/archive_format.rs   # + page_directory()：名/字节数/CRC32，零解压
crates/lanrurugi-scanner/src/fingerprints.rs     # 新：FingerprintStore（load/layer1/ensure_sha1/ensure_phash/remove）
crates/lanrurugi-scanner/src/pipeline.rs         # 入库后异步补第一层
crates/lanrurugi-storage/src/bookmarks.rs        # JSON 记录、Lua upsert、兼容解析、备份/升级原语
crates/lanrurugi-api/src/page_relocate.rs        # 新：PageAnchor / relocate / RelocationReport + I/O 层
crates/lanrurugi-api/src/revision_carryover.rs   # 改用 page_relocate；apply 返回报告
crates/lanrurugi-api/src/bookmarks.rs            # 新建书签后 best-effort 补锚
crates/lanrurugi-api/src/page_identity_jobs.rs   # 新：/database/fingerprint-backfill、启动后的 anchor_marks_once
crates/lanrurugi-server/src/main.rs              # 启动时 migrate_legacy（同步）+ anchor_marks_once（后台）
crates/lanrurugi-core/src/entities.rs            # PageIdentity；Stamp.anchor
crates/lanrurugi-storage/src/repository.rs       # 图章读写 anchor 字段、set_anchor
crates/lanrurugi-api/src/archives.rs             # purge 时删指纹文件
crates/lanrurugi-api/src/plugins.rs              # 替换报告写进 retired 记录；新版本搬运完成后才公开
crates/lanrurugi-api/src/download_manager/ingest.rs  # Publication { Now, AfterUploadPass, ByCaller }；ingest_downloaded_file_held
crates/lanrurugi-api/policy/route_policy.csv     # 新路由的 token_guest deny
apps/frontend/src/pages/Settings/GlobalSection.tsx + api/hooks.ts + locales  # 指纹补算按钮
```

**Structure Decision**: 指纹存储放 scanner（它已拥有档案读取原语，`imgcompare` 依赖 scanner 而非相反，所以感知哈希通过调用方传入的闭包计算）；重定位放 api（需要 AppState）。

## Departures from issue #435 text

- `relocate` 的哈希回调是**批量**的（`FnOnce(&[u32]) -> HashMap<u32, [u8;20]>`，只调用一次，参数是所有锚候选页的并集），而不是逐页 `Fn(u32)`：非 zip 格式逐页回调会把同一个档案从头扫 N 次；批量还让"每页最多哈希一次"与"尺寸组为空时零解压"在类型上成立。
- `PageAnchor.size` 是 `Option<u64>`：补丁页和电子书页拿不到字节数。
- 迁移不是 issue 说的"手动触发的 job"，而是启动时同步一次性转换格式（只读写 Redis，毫秒级）+ 启动后自动补一次页身份（用户要求）。
- 图章也持久化页身份（用户要求"书签和图章一起升级"），issue 原文是图章不存锚。
- 增加"图片特征"一级（issue 只有三级），放在内容之后、名称之前；`relocate` 多一个同样只调用一次、按需调用的批量回调。动图取总帧数 + 4 个抽样帧（`lanrurugi_scanner::animation::sample_frames`），指纹库的 `phash` 字段存这一层的文本编码（静图 16 位十六进制，动图 `a<帧数>:<hex>,…`）。
- 中央目录读取放在指纹库第一层里（`page_directory`），不单独暴露 `directory_entries`。
