# Implementation Plan: 快速查看第三方画廊

**Branch**: `038-quick-view` | **Date**: 2026-12-21 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `/specs/038-quick-view/spec.md`

## Summary

下载插件新增可选能力 `quick_view`：导出 `openGallery`（解析画廊，给出标题、标签和取页方式）与
`resolvePage`（逐页模式下解析第 N 页的图片地址）。服务端 `api::quick_view` 持有内存中的快速查看会话
（编号 `QV` + 32 位十六进制），按插件给出的方式取每页原始字节：直接地址、逐页问插件、或 zip 按段读取。
zip 的目录解析复用 `lanrurugi-scanner` 的 `ZipIndex`（改为对任意 `Read + Seek` 泛型），远程一侧是一个
「缺哪段报哪段」的稀疏文件，异步驱动按段补齐后重试，所以页面列表、文件名解码和排序与正式入库完全一致。
取到的原始字节缓存在 `<temp>/quickview/<会话>/`，再交给从 `archives.rs` 拆出的同一条转码管线
（`render_raw_page` + `page_response`），阅读器得到和普通档案一样的页面响应。前端阅读器认出 `QV` 编号后，
元数据、页面列表、缩略图走 `/api/quickview/{id}/…`，隐藏入库后才有的功能，提供「保存到书库」。

## Technical Context

**Language/Version**: Rust 2021（工作区现有版本）；TypeScript（React 19 前端、Deno 插件）

**Primary Dependencies**: axum、reqwest（经 `download_manager::outbound::outbound_client`）、`zip` 9.1（scanner 已用）、
tokio；前端 TanStack Query

**Storage**: 会话只在进程内存；原始页面缓存在 `<temp>/quickview/`（计入 `tempmaxsize` 的回收）；转码结果沿用
`<temp>/resize_page/`。不写 Redis。

**Testing**: scanner 单元测试（泛型 zip 读取与稀疏文件的缺段重试）、api 单元测试（会话、页面编号、路由策略）；
真实站点验证写在 quickstart（地址只来自环境变量 / 本地书库来源标签，不进仓库）

**Target Platform**: Linux 服务器（容器）、现有原生包

**Project Type**: web service + SPA

**Performance Goals**: E-Hentai 首页 ≤ 5 s（实测单页 0.7–1 s）；chaika 首页前传输量 < 压缩包 10 %（实测单次按段请求约 1.3 s）

**Constraints**: 取图并发 ≤ min(插件规则 `max_concurrent`, 3)；会话闲置 2 h 回收；对外 HTTP 只经出站客户端
（遵守出站网卡设置）；访客/令牌拒绝

**Scale/Scope**: 单用户自用部署；同时几个会话；单本几十到上千页

## Constitution Check

| 原则 | 结论 |
|---|---|
| I 用户数据延续 | 不改任何存储格式，不写 Redis，无迁移。✅ |
| II API 契约 | 只新增 `/api/quickview/*`，旧接口不变；进 `route_policy.csv`（仅登录会话），文档 sidecar 补齐。✅ |
| III 资源与并发 | 解压、转码走 `run_blocking`；取图有并发上限；临时文件计入回收；会话有闲置回收。✅ |
| IV 插件沙箱 | 插件只解析，字节由宿主取；新导出可选，经 `capabilities` 声明；宿主不按插件名分支。✅ |
| V 网络信任边界 | 对外请求只由服务端发，只给登录用户；不把凭证给前端。✅ |
| VI 阶段范围 | Phase 1 附加功能，不依赖 Phase 2。✅ |
| VII 前端规范 | 用 common-ui；文字走 i18n（zh/en/ja）；颜色不写死。✅ |
| VIII 外部资源归属 | HTTP 用 `outbound_client`；`<temp>/quickview/` 由 `quick_view/cache.rs` 独占并登记为 `fs-write` 所属模块；插件调用经 `plugins.rs` 的业务函数。✅ |

## Project Structure

### Documentation (this feature)

```text
specs/038-quick-view/
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── api.md
│   └── plugin-quick-view.md
└── tasks.md
```

### Source Code (repository root)

```text
crates/lanrurugi-scanner/src/archive_format.rs   # ZipIndex 泛型化；zip_pages_from / zip_entry_from / zip_entry_span_from
crates/lanrurugi-plugin/src/pool.rs              # open_gallery / resolve_page
crates/lanrurugi-plugin/dispatcher/dispatcher.ts # open_gallery / resolve_page 分派
crates/lanrurugi-plugin/dispatcher/plugin-sdk.ts # 类型与 JSDoc，SDK_VERSION 升小版本
crates/lanrurugi-api/src/archives.rs             # 拆出 PageRequest / render_raw_page / page_response
crates/lanrurugi-api/src/plugins.rs              # quick_view_plugin_for / open_gallery / resolve_page（带登录）
crates/lanrurugi-api/src/quick_view/
├── mod.rs        # 路由、处理函数、会话表与闲置回收
├── source.rs     # 取页：直接地址 / 逐页 / zip；并发闸门
├── remote_zip.rs # 稀疏文件 + 按段补齐驱动
└── cache.rs      # <temp>/quickview/ 的读写删（fs-write 所属）
crates/lanrurugi-api/policy/route_policy.csv     # /api/quickview/* 仅会话
crates/lanrurugi-api/src/download_manager/ingest.rs # 回收清单加入 quickview
docs/api/sidecar/quick-view.yaml                  # 接口文档
plugins/download/ehentai.ts, chaika.ts           # 实现 quick_view
apps/frontend/src/lib/quickView.ts               # isQuickViewId / archiveApiBase
apps/frontend/src/api/hooks.ts                   # 元数据/页面/缩略图按编号选接口；useStartQuickView
apps/frontend/src/pages/Upload/…                  # 「快速查看」入口
apps/frontend/src/pages/Reader/Reader.tsx        # 快速查看模式：关闭入库功能、保存到书库
apps/frontend/src/i18n/locales/{zh,en,ja}.json
docs/architecture.md                              # 新进程内状态与临时目录
scripts/resource-access/owners.toml               # 登记 quick_view/cache.rs
```

**Structure Decision**: 服务端新模块 `api::quick_view`，复用现有页面转码管线与插件池；前端复用 `Reader`，按编号前缀切换数据来源。

## Complexity Tracking

无违反项。
