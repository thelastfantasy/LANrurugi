# Implementation Plan: 下载插件之间转交链接

**Branch**: `039-download-handoff` | **Date**: 2026-12-21 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `specs/039-download-handoff/spec.md`（issue #559）

## Summary

下载插件可以返回「转交链接」或「可选项」。程序按网址把每个转交条目交给负责的下载插件（只一层），每个条目成为一个子队列项，
组头复用本地文件夹上传的分组与自动建单行本；可选项让队列项停在新的「等待选择」状态，用户在选择窗口确认（或按下载源优先级自动选）
后程序带着选择再调一次插件。分卷与带密码的包下完后用随程序附带的 7-Zip 合并解压再入库。参考实现：rapidgator 登录 + 下载插件（会员官方接口），
dlraw 下载 + 订阅插件。插件参数新增 `password` 类型（不回传浏览器、不进活动记录），登录插件可声明「测试」。

阶段一（US1、US2，可单独发布）：转交、子项、`password` 参数、测试登录、令牌过期重登、rapidgator 两个插件。
阶段二（US3–US5）：可选项与等待选择、选择窗口、下载源状态与自动选择、分卷解压、dlraw 两个插件、订阅接入。

## Technical Context

**Language/Version**: Rust（workspace 现用版本）、TypeScript（React 19 前端、Deno 插件）

**Primary Dependencies**: 现有 Axum / Tokio / reqwest（经 `lanrurugi-egress`）/ Redis；前端 TanStack Query、`@dnd-kit/sortable`（下载源排序）、
common-ui；新外部程序 7-Zip `7zz` 25.x（随镜像与原生包分发）

**Storage**: Redis —— 队列项新增可选字段、`UploadFolder` 新增可选字段、插件选项新增三项覆盖；全部 `serde(default)`，不需要启动时转换

**Testing**: `mise run check-crate`（api、storage、unpack）的单元测试；插件用 `deno test` 喂固定 HTML / JSON；quickstart 实测

**Target Platform**: Linux 容器（主）、原生包 Linux x86_64/aarch64、macOS arm64、FreeBSD x86_64

**Project Type**: Web 服务 + 前端（单 workspace）

**Performance Goals**: rapidgator 开始传输 ≤ 10 s；作品页到选择窗口 ≤ 15 s（20 条目内）；解压只在分卷 / 带密码时发生

**Constraints**: 网盘凭据只在服务端；解压中间文件计入 `tempmaxsize`；7-Zip 子进程限定在单个工作目录、`nice` 低优先级、超时 30 分钟

**Scale/Scope**: 一部作品几十个条目、每条目最多十几个分卷；同时下载数受现有每插件 / 每域名限制

## Constitution Check

| 原则 | 结论 |
|---|---|
| I 数据连续 | 只新增可选字段，旧记录照常读；不改已有形状，不需要启动转换。 |
| II API 归属 | 新接口写进 `docs/api/sidecar/handoff.yaml`，由 011 生成器合并、路由扫描兜底。 |
| III 资源与并发 | 解压是子进程，不占 Tokio 线程；同时解压数上限 1（按核心数 30% 也通常 ≥1，取 1 简单且足够），低优先级。 |
| IV 插件沙箱 | 聚合站插件不调用别的插件、拿不到别的插件的参数与登录结果，网络权限只含自己声明的域名；网盘真实地址由程序下载。 |
| V 秘密与信任边界 | 账号密码只在服务端 `customargs`；`password` 类型不回传浏览器、活动记录写 `***`；令牌只在插件参数里传递。 |
| VI 分期 | 与翻译（Phase 2）无关。 |
| VII 前端纪律 | 选择窗口、组头、设置控件用 common-ui（`Modal`、`Checkbox`、`RadioGroup`、`Select`）；页面 `index.tsx` 只放页面组件；新颜色（「已有」「没有插件」）加到 5 个主题文件；用户可见行为须在浏览器实测。 |
| VIII 资源所有者 | 7-Zip 调用放新 crate `lanrurugi-unpack`（子进程所有者，登记 `owners.toml`）；解压目录写入走 `fsutil` / temp 所有者；队列与组的 Redis 读写在 `lanrurugi-storage`；入库照旧经 `state.lifecycle`；程序代码不出现插件名字（按 `url_pattern` 匹配）。 |

无违反，Complexity Tracking 为空。设计完成后复查：结论不变。

## Project Structure

### Documentation (this feature)

```text
specs/039-download-handoff/
├── spec.md
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── plugin-handoff.md
│   └── api.md
├── checklists/requirements.md
└── tasks.md            # /speckit-tasks
```

### Source Code (repository root)

```text
crates/
├── lanrurugi-unpack/                 # 新：7-Zip 子进程（列目录、判断加密、解压、超时、错误分类）
├── lanrurugi-storage/src/
│   ├── download_queue.rs             # AwaitingSelection / HandedOff、pending_selection、handoff 字段
│   ├── upload_folders.rs             # kind / source_url / plugin
│   └── plugin_options.rs             # handoff_* 覆盖
├── lanrurugi-core/src/
│   ├── jobs.rs                       # PHASE_RESOLVE / PHASE_UNPACK
│   └── queue_error.rs                # 新错误种类
├── lanrurugi-plugin/
│   ├── src/protocol.rs               # HandoffItem / HandoffOptions / TestLoginResult / password 参数 / relogin
│   └── dispatcher/plugin-sdk.ts      # SDK 2.8.0
├── lanrurugi-api/src/
│   ├── handoff/                      # 新：建组与子项、选择接口、下载源状态、自动选择、已有判断
│   ├── plugins.rs                    # 解析新结果、子项启动走网盘插件、多分卷、relogin 重试、test-login、password 遮蔽
│   ├── download_queue.rs             # 组头删除连带子项、子项重试跳过已完成分卷
│   ├── download_manager/unpack.rs    # 新：下完→解压→选出入库文件
│   ├── upload_folders.rs             # 转交组完成时建单行本（复用）
│   ├── subscriptions/                # 订阅条目限定
│   └── policy/route_policy.csv       # test-login 仅会话
├── lanrurugi-server/src/
│   ├── install_layout.rs             # LANRURUGI_7ZZ
│   └── capabilities.rs               # 报告 7-Zip
plugins/
├── login/rapidgator.ts
├── download/rapidgator.ts
├── download/dlraw.ts
└── discovery/dlraw.ts
apps/frontend/src/
├── pages/Upload/HandoffGroupRow.tsx  # 组头（复用 FolderUploadRow 的展开）
├── pages/Upload/SelectionModal/      # 选择窗口（表格、快捷按钮、汇总）
├── pages/Upload/QueueItemRow.tsx     # 等待选择行、子行「经由 …」与阶段
├── pages/PluginParametersForm.tsx    # password 输入、测试按钮
├── pages/PluginOptionsForm.tsx       # 下载源优先级（拖动）、自动选择、选卷策略
└── i18n/locales/{zh,en,ja}.json
Dockerfile / Dockerfile.dev / scripts/build-native-assets.sh / scripts/package-native.sh   # 附带 7zz
docs/plugin-dev/… / apps/docs-site 插件指南                                            # 转交流程与示例
```

**Structure Decision**: 沿用现有 workspace；新增一个只做 7-Zip 调用的 crate（子进程所有者需要独立模块），其余都落在现有模块旁。
程序侧转交逻辑集中在 `lanrurugi-api/src/handoff/`，`plugins.rs` 只负责把新结果分派过去，避免这个已很大的文件继续膨胀。

## 关键流程

1. **转交**：`start_download` 解析结果 → `handoff` → `handoff::create_children(parent, items)`：建（或复用）组、逐条目
   `resolve_download_plugin_for_url`、建子项（解析失败的直接 `Error`）、组头 `HandedOff`、子项入队。
2. **子项启动**：`start_download` 见到 `item.handoff` → 对每个未完成分卷调该插件 `exec_download`（带 `with_login_cookies`），
   插件返回 `handoff`/`options` → `HandoffTooDeep`；`relogin` → 清缓存重试一次；镜像依次尝试 → 得到 N 个 `DownloadRequest` →
   现有 `run_managed_downloads`（不打包）→ 多分卷或有密码时 `unpack` → 入库（`source:` = 作品页 `#` 键）→ 组计数。
3. **等待选择**：结果是 `options` → 订阅条目限定 → 自动选择开：`handoff::auto_select` 得到 choices 直接走第 4 步；
   关：存 `pending_selection`、状态 `AwaitingSelection`。
4. **确认**：`POST .../selection` 校验 → 再调插件（带 `selection`）→ 得到 `handoff` → 第 1 步；选中却没返回的条目建为
   `HandoffItemGone` 错误子项。

## Complexity Tracking

无。
