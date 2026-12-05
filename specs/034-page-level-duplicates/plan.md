# Implementation Plan: 页级重复检测

**Branch**: `feat/034-page-level-duplicates` | **Date**: 2026-12-05 | **Spec**: [spec.md](spec.md)

## Summary

重复扫描增加「深度」方式：封面比对照常做完，再用 031 指纹库的页指纹找候选（字节相同页、抽样页图像哈希）并逐页核验，核验通过的对作为页级边并入分组，包含关系单独成组。扫描清理时让新组继承旧组里每本档案的决定。决策见 [research.md](research.md)。

## Technical Context

**Language/Version**: Rust（workspace edition），TypeScript（React 19）

**Primary Dependencies**: 已有的 `lanrurugi-scanner::fingerprints`、`lanrurugi_core::concurrency`、`image`；不新增依赖

**Storage**: 不新增键；页指纹在 `<thumb_dir>/fingerprints/`（031），分组与决定在原有的 `LANRURUGI_DUP_GROUPS` / `LANRURUGI_DUP_DECISIONS`

**Testing**: `mise run test-one` 跑 `lanrurugi-api` 的 `duplicates` 模块（纯函数为主）；前端 vitest 只测新增的纯函数；开发环境全库深扫做人工核对

**Performance Goals**: 普通扫描不变；深扫指纹阶段每本解码 ≤ 18 页，二次扫描 0 解码

**Constraints**: 限核共享线程池；批间可停止；不在 Rust 里点名插件；新增界面颜色走主题类

**Scale/Scope**: 开发库约 500 本；NAS 约 1.1 万本

## Constitution Check

| Principle (2.0.0) | Check | Result |
|---|---|---|
| I. 用户数据延续 | 不改存储形状；分组/决定字段只追加；决定继承减少丢失 | Pass |
| II. 接口自主 | `POST /database/duplicates/scan` 加可选 `mode`；组证据字段追加；OpenAPI sidecar 同步 | Pass |
| III. 资源节制 | 解码走共享限核池、分批、可停止；只解码候选需要的页；结果持久化不重算 | Pass |
| IV. 插件 | 不涉及 | n/a |
| V. 密钥 | 不涉及 | n/a |
| VI. 分阶段 | 全量页索引（P3）、电子书/加密（P4）明确不做 | Pass |
| VII. 前端 | 用 common-ui 组件；新增颜色走 5 个主题类 | Pass |

## Project Structure

```text
crates/lanrurugi-api/src/duplicates/
├── deep.rs        # NEW: 候选（字节相同页、抽样页）、核验 DP、判定、包含关系
├── detect.rs      # build_groups 接受页级边；chain_marker 容忍缺封面
├── model.rs       # PairEvidence / GroupRecord 追加字段
├── mod.rs         # ScanParams.mode；run_scan 插入深扫阶段；包含组跳过评审
└── scan.rs        # ScanPhase::{Fingerprints, Verify}；prune 继承决定
apps/frontend/src/
├── api/{types.ts,hooks.ts}       # 字段与 mode 参数
├── pages/Duplicates.tsx           # 深扫开关、阶段文字、证据行、包含关系
└── locales/*/translation.json     # 新文案（4 种语言）
docs/api/sidecar/*.yaml, docs/architecture.md, README*.md
```

**Structure Decision**: 深扫逻辑独立成 `deep.rs`，纯函数（候选、DP、判定）与 I/O（读写指纹库）分开，纯函数单测覆盖。

## Complexity Tracking

无。
