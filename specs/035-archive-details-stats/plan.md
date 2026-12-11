# Implementation Plan: 档案/单行本详情与阅读统计

**Branch**: `feat/362-reading-stats` | **Date**: 2026-12-08 | **Spec**: [spec.md](spec.md)

## Summary

两块互相独立的数据，加一组界面：

1. **来源**：档案记录新增 `origin` 字段（JSON），在入库那一刻由入库路径写入（扫描、下载/订阅/上传/分享导入、拆分），覆盖更新时并入旧版本的来源并追加一条更新记录。已有档案由启动后的一次性后台回填补上（下载队列条目 → 入库活动记录 → 留空即「未记录」）。
2. **阅读统计**：新的只写入口 `POST /archives/{id}/read-events`，事件按身份（登录设备 / 令牌 / 访客匿名编号）累加进每档案两层 hash：全部时间一份（不过期），按设置时区的每天一份（35 天过期）。访客受设置开关与每档案 50 个上限约束。读取接口按 7 天 / 30 天 / 全部汇总，单行本合并成员并换算连续页码，批量接口一次汇总多本；导出由服务端生成 CSV / XLSX。
3. **界面**：统计 modal（档案与单行本共用）、概览里的来源分区、右键菜单 / 底部菜单 / 概览入口、批量处理的「统计」操作、设置里的访客统计开关与清除、阅读器的事件上报。

决策见 [research.md](research.md)，存储见 [data-model.md](data-model.md)，接口见 [contracts/api.md](contracts/api.md)。

## Technical Context

**Language/Version**: Rust（workspace edition），TypeScript（React 19）

**Primary Dependencies**: 新增 `rust_xlsxwriter`（XLSX 导出，MIT/Apache-2.0）；时区仍用已有的 `chrono-tz`（换 jiff 是之后的独立待办）

**Storage**: 档案 hash 追加 `origin` 字段；配置库新增 `LANRURUGI_READSTAT:{id}`（不过期）与 `LANRURUGI_READSTAT:{id}:{YYYY-MM-DD}`（35 天）；回填完成标记 `LANRURUGI_ORIGIN_BACKFILL_035`；设置字段 `guest_read_stats`

**Testing**: `check-crate`；`lanrurugi-core` 的来源模型单测；api 里纯函数（身份键、窗口日期、单行本页码换算、CSV 生成）随 crate 单测写好但不主动跑 api 的 test-crate（用户规则）；前端只跑新增纯函数的 vitest 单文件；开发环境 curl + Redis 实测

**Performance Goals**: 单本统计 ≤ 1 秒（最多 31 个 hash 一次管道读）；500 本批量 ≤ 5 秒（分批管道）；事件写入一次 Lua 调用

**Constraints**: 事件入口绝不碰 `progress` / `lastreadtime` / 现有全局翻页统计；访客不存 IP/UA；统计读取只给管理员（session 与 admin 令牌）；新增颜色走 5 个主题类

**Scale/Scope**: NAS 约 1.1 万本；公开实例访客数不设上限，但每本记录的访客数封顶

## Constitution Check

| Principle (2.0.0) | Check | Result |
|---|---|---|
| I. 用户数据延续 | 只追加字段与新键；回填只写空的 `origin`，可重跑；不改已有统计 | Pass |
| II. 接口自主 | 新接口全部写进 sidecar 并进 `route_policy.csv` | Pass |
| III. 资源节制 | 事件写入是单次 Lua；读取管道化；回填在后台分批、限速；不新开线程池 | Pass |
| IV. 插件 | 不涉及；来源只记录插件命名空间字符串，不按插件分支 | Pass |
| V. 密钥与信任边界 | 访客身份是浏览器自生成的匿名编号，不存 IP/UA；来源与统计不对访客、只读令牌开放 | Pass |
| VI. 分阶段 | 跨设备个人进度、实时看板、上线前阅读的身份回填明确不做 | Pass |
| VII. 前端 | 用 common-ui 组件；新颜色加到 5 个主题文件；文案 4 种语言 | Pass |

## Project Structure

```text
crates/lanrurugi-core/src/
└── origin.rs                 # NEW: ArchiveOrigin / OriginKind / OriginUpdate（serde）
crates/lanrurugi-core/src/entities.rs        # Archive.origin
crates/lanrurugi-storage/src/
├── repository.rs             # origin 字段读写（None 时保留，同 replaced_at）
├── read_stats.rs             # NEW: 键名、Lua 写入、窗口读取、搬移、删除、清访客
└── keys.rs                   # 新键名常量
crates/lanrurugi-scanner/src/pipeline.rs     # IngestOptions.origin；缺省记为扫描入库
crates/lanrurugi-api/src/
├── origin.rs                 # NEW: 由队列条目构造来源；GET 来源接口；启动回填
├── read_stats.rs             # NEW: 事件入口、单本/单行本/批量统计、关联档案、导出、清访客
├── download_manager/ingest.rs# 把队列条目的来源传进入库
├── archive_split.rs          # 拆分产物记来源
├── revision_carryover.rs     # 覆盖更新：并入来源、搬统计
├── recycle.rs                # 永久删除时删统计
├── settings.rs               # guest_read_stats
└── lib.rs / routes           # 挂路由
crates/lanrurugi-api/policy/route_policy.csv
apps/frontend/src/
├── api/{types.ts,hooks.ts}
├── lib/readEvents.ts         # NEW: 访客编号、停留计时、上报（含 sendBeacon）
├── components/ArchiveStats/  # NEW: StatsModal、OriginSection、BatchStats
├── pages/Reader/Reader.tsx   # 接上事件上报
├── pages/Reader/ArchiveOverviewOverlay/*  # 来源分区与统计入口
├── pages/Library/ArchiveContextMenu.tsx   # 「统计」入口
├── pages/Library/BatchOperations*         # 批量统计
├── pages/Settings/*                        # 访客统计开关与清除
└── i18n/locales/*.json
apps/frontend/public/legacy/themes/*.css   # 统计条形颜色类
docs/api/sidecar/*.yaml, docs/architecture.md, README.md, docs/comparison-with-lanraragi.md
```

**Structure Decision**: 来源与统计各成一个模块，存储层（storage）只管键和原子写，api 层管身份解析、窗口、单行本换算与导出。纯函数与 I/O 分开以便单测。

## Complexity Tracking

无。
