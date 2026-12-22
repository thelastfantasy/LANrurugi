# Tasks: 下载插件之间转交链接

**Input**: `specs/039-download-handoff/`（plan.md、spec.md、research.md、data-model.md、contracts/、quickstart.md）

**Tests**: spec 未要求 TDD；只为纯逻辑（自动选择、已有判断、选择校验、7-Zip 错误分类、dlraw 解析）写单元测试，其余靠 quickstart 实测。

## Phase 1: Setup

- [x] T001 新建 crate `crates/lanrurugi-unpack`（`Cargo.toml`、`src/lib.rs` 空骨架），加入 workspace `Cargo.toml` 的 members 与 workspace 依赖
- [x] T002 [P] 登记 `crates/lanrurugi-unpack/src/lib.rs` 为子进程所有者（`resource-owner: subprocess`）in `scripts/resource-access/owners.toml`，并登记 `crates/lanrurugi-api/src/download_manager/unpack.rs` 为 `<temp>/handoff/` 的写入所有者
- [x] T003 [P] 镜像附带 7-Zip：下载 7-zip.org 官方 `7zz`（25.x，x86_64/arm64，固定 sha256）装到 `/usr/local/bin/7zz`，并改掉第 274 行「不需要外部 7z」的注释 in `Dockerfile`、`Dockerfile.dev`
- [x] T004 [P] 原生包附带 `7zz`（Linux x86_64/aarch64、macOS arm64 用官方构建；FreeBSD 声明依赖 `7-zip` 包）in `scripts/build-native-assets.sh`、`scripts/package-native.sh`，冒烟检查 `7zz i` in `scripts/smoke-native.sh`
- [x] T005 [P] `install_layout` 在未设置时把 `LANRURUGI_7ZZ` 指向安装前缀里的 `7zz`（存在才设）in `crates/lanrurugi-server/src/install_layout.rs`；`capabilities::log_summary` 报告是否找到 7-Zip in `crates/lanrurugi-server/src/capabilities.rs`

## Phase 2: Foundational（所有用户故事的前提）

- [x] T006 协议类型：`HandoffItem`、`HandoffPart`、`HandoffOptions`、`HandoffOptionItem`、`PluginDownloadResult` 增加 `handoff`/`options`、`PluginError.relogin`、`PluginParameter` 的 `password` 类型、`TestLoginResult`、`PluginOptionsResult.handoff` in `crates/lanrurugi-plugin/src/protocol.rs`
- [x] T007 [P] SDK 2.8.0：同名 TS 类型与 JSDoc（按 contracts/plugin-handoff.md），`DownloadHostArgs.selection`，`capabilities: "test_login"`，`SDK_VERSION = "2.8.0"` in `crates/lanrurugi-plugin/dispatcher/plugin-sdk.ts`；`testLogin` 的分派 in `crates/lanrurugi-plugin/dispatcher/dispatcher.ts`；插件池 `test_login(namespace, args)` in `crates/lanrurugi-plugin/src/pool.rs`
- [x] T008 [P] 队列项新增 `pending_selection`、`handoff: HandoffChild`（`parent_id`、`item_key`、`label`、`source_id`、`parts[{url, mirrors, mirror_index, size, done}]`、`password`），新状态 `AwaitingSelection`、`HandedOff`（`is_in_flight`/`is_startable` 都为否）；序列化给前端时去掉 `password`、加 `has_password` in `crates/lanrurugi-storage/src/download_queue.rs`
- [x] T009 [P] `UploadFolder` 增加 `kind`（缺省 `local`）、`source_url`、`plugin`；`create` 接受这些字段 in `crates/lanrurugi-storage/src/upload_folders.rs`
- [x] T010 [P] 插件选项覆盖增加 `handoff_source_order`、`handoff_auto_select`、`handoff_volume_policy` in `crates/lanrurugi-storage/src/plugin_options.rs`
- [x] T011 [P] 阶段常量 `PHASE_RESOLVE`、`PHASE_UNPACK` in `crates/lanrurugi-core/src/jobs.rs`；新错误种类 `NoPluginForUrl`、`HandoffTooDeep`、`HandoffItemGone`、`ArchivePasswordRequired`、`ArchivePasswordWrong`、`UnpackFailed`、`UnpackNoImages`、`UnpackNoSpace`、`UnpackToolMissing` in `crates/lanrurugi-core/src/queue_error.rs`
- [x] T012 [P] 前端类型同步（队列项新字段与状态、组记录新字段、选择接口响应、`TestLoginResult`、插件选项新字段）in `apps/frontend/src/api/types.ts`

**Checkpoint**: `mise run check-crate -- lanrurugi-core lanrurugi-storage lanrurugi-plugin` 通过。

## Phase 3: User Story 1 — rapidgator 会员下载（P1）🎯 MVP

**Goal**: 配好会员账号后粘贴 rapidgator 链接直接下载。**Independent Test**: quickstart 场景 1–3。

- [x] T013 [US1] `password` 参数：`GET /plugins/settings` 返回 `{set}`、`PUT` 收到 `{set:true}` 保留原值；`named_plugin_parameters` 把 `password` 值写成 `"***"`；`coerce_customarg` 把它当字符串 in `crates/lanrurugi-api/src/plugins.rs`
- [x] T014 [US1] `relogin`：`start_download` 的插件错误带 `relogin: true` 时清掉对应登录插件的 `login_cache` 项、重跑 `with_login_cookies` 并重试一次 `exec_download`；`login_cache` 增加按登录命名空间删除 in `crates/lanrurugi-api/src/plugins.rs`
- [x] T015 [US1] `POST /plugins/test-login?namespace=`（插件须声明 `test_login`，用已保存设置）in `crates/lanrurugi-api/src/plugins.rs`；`route_policy.csv` 对 `token_admin`、`token_guest`、`guest_visitor` deny in `crates/lanrurugi-api/policy/route_policy.csv`；authz 单元测试 in `crates/lanrurugi-api/src/authz.rs`
- [x] T016 [P] [US1] 登录插件 `login/rapidgator.ts`：参数邮箱（required）、密码（password, required）；`execLogin` 调 `/api/v2/user/login` 返回 `x-lrr-rapidgator-token`/`-premium` 头；`testLogin` 调 `/api/v2/user/info` 给出账号类型、到期时间、剩余流量；2FA 账号返回明确错误 in `plugins/login/rapidgator.ts`
- [x] T017 [P] [US1] 下载插件 `download/rapidgator.ts`：`url_pattern` 匹配 `rapidgator.net/file/<hex>` 与 `rg.to/file/<hex>`，`login_from` 指向登录插件；无令牌 → `settings:"login"`「需要先配置账号」；非会员或 `delay>0` → 「需要会员账号」；`401` → `relogin: true`；`404` → 「文件不存在」；成功返回一个 `downloads` in `plugins/download/rapidgator.ts`
- [x] T018 [P] [US1] `deno test`：用固定 JSON 覆盖两个插件的成功、非会员、令牌失效、文件不存在分支 in `tests/plugins/rapidgator_test.ts`（插件目录里的每个 `.ts` 都会被当成插件加载，测试放在 `tests/plugins/`）
- [x] T019 [US1] 参数表单：`password` 类型用 common-ui `Input type="password"`，已设置时显示「已设置」占位、可清除；登录插件声明 `test_login` 时显示「测试」按钮（先保存再测，结果列表显示 `details`）in `apps/frontend/src/pages/PluginParametersForm.tsx`、`apps/frontend/src/api/hooks.ts`
- [x] T020 [P] [US1] 文案 zh/en/ja（测试按钮、已设置、新插件错误码「需要会员账号」「需要先配置账号」「文件不存在」）in `apps/frontend/src/i18n/locales/{zh,en,ja}.json`

**Checkpoint**: 场景 1–3 实测通过。

## Phase 4: User Story 2 — 转交（P1）

**Goal**: 插件返回 `handoff`，程序转交给负责的插件，逐条目子行。**Independent Test**: quickstart 场景 4。

- [x] T021 [US2] `handoff::create_children(state, parent, items, make_tankoubon)`：建 `kind=handoff` 组（名=作品名或父项标题）、逐条目 `resolve_download_plugin_for_url`（命中自己 → `HandoffTooDeep`，没命中 → `NoPluginForUrl`，都直接建为 `Error` 子项）、子项写 `handoff` 与 `upload_folder{id,index}`、组头改 `HandedOff` 并挂同一组、子项入队 in `crates/lanrurugi-api/src/handoff/mod.rs`（新模块，在 `crates/lanrurugi-api/src/lib.rs` 声明）
- [x] T022 [US2] `start_download` 分派：结果是 `handoff` → `create_children`；当前项本身是子项时结果是 `handoff`/`options` → `HandoffTooDeep` in `crates/lanrurugi-api/src/plugins.rs`
- [x] T023 [US2] 子项启动：对每个未完成分卷调网盘插件 `exec_download`（`PHASE_RESOLVE`，经 `with_login_cookies` 与 T014 的重试）、当前链接失败时按 `mirrors` 依次换、汇成 `DownloadRequest` 列表交给 `run_managed_downloads`（不打包）、完成的分卷记 `done`；某个分卷的全部镜像都失败且子项带备选源（`handoff.fallback_sources`，自动选择时写入）时，用下一个源重新向组头插件取该条目的链接再试，没有备选源才失败；单分卷无密码时按普通下载入库 in `crates/lanrurugi-api/src/handoff/child.rs`、`crates/lanrurugi-api/src/plugins.rs`
- [x] T024 [US2] 子项入库时档案 `source:` = 组的 `source_url` + `#` + `item_key`（组头地址为空时用父项 `url`）；完成 / 失败计入组（复用 `upload_folders::file_finished`，`kind=handoff` 同样建单行本）in `crates/lanrurugi-api/src/download_manager/ingest.rs`、`crates/lanrurugi-api/src/upload_folders.rs`
- [x] T025 [US2] 删除组头 = 删除全部子项（各自清暂存），子项重试跳过 `done` 分卷；服务重启时处在取地址 / 合并解压的子项回到可重试的 `Error`（已完成的分卷保留，分卷都已完成时重试直接从解压开始）；`HandedOff` 不可启动、不进「清除已完成」直到子项都结束 in `crates/lanrurugi-api/src/download_queue.rs`
- [x] T026 [P] [US2] 单元测试：`create_children` 的命中 / 未命中 / 命中自己、`item_key` 重复拒绝、`source:` 拼法 in `crates/lanrurugi-api/src/handoff/mod.rs`
- [x] T027 [US2] 组头行：作品名（N 项）、汇总进度、展开子行（复用 `FolderUploadRow` 的展开与单行本勾选）in `apps/frontend/src/pages/Upload/HandoffGroupRow.tsx`；子行显示「经由 <源>」与 `PHASE_RESOLVE`/`PHASE_UNPACK` 阶段，新错误码按 `kind` 翻译 in `apps/frontend/src/pages/Upload/QueueItemRow.tsx`、`apps/frontend/src/pages/Upload/queuePhases.ts`
- [x] T028 [P] [US2] 文案 zh/en/ja（经由、取地址、合并解压、新错误种类）in `apps/frontend/src/i18n/locales/{zh,en,ja}.json`
- [x] T029 [US2] 测试插件 `plugins/custom/download/handoff-fixture.ts`（只在开发环境放，不提交；quickstart 场景 4 写明内容）并实测场景 4

**Checkpoint**: 阶段一完成，可单独发布。

## Phase 5: User Story 3 — 聚合站选择（P2）

**Goal**: 粘贴作品页 → 等待选择 → 选择窗口 → 父子行。**Independent Test**: quickstart 场景 5。

- [x] T030 [US3] 结果是 `options` → 存 `pending_selection`、状态 `AwaitingSelection`（自动选择开时走 T046/T047）in `crates/lanrurugi-api/src/plugins.rs`、`crates/lanrurugi-api/src/handoff/mod.rs`
- [x] T031 [US3] 下载源状态：每个源取一个链接 `resolve_download_plugin_for_url` → `no_plugin` / `ready`（无 `login_from` 或登录插件 required 参数都已填）/ `needs_account`（附登录插件命名空间）in `crates/lanrurugi-api/src/handoff/sources.rs`
- [x] T032 [US3] 已有判断：条目来源 `<作品页>#<key>` 在来源登记里 → `owned`；条目有卷号范围时，书库里标题经 016 的发行标记清理（`release_markers.rs`）与全角半角统一后等于作品名、且卷号相同的档案也算 in `crates/lanrurugi-api/src/handoff/owned.rs`（来源登记查询经 `lanrurugi-storage` 现有仓库方法，缺的方法加到该仓库）
- [x] T033 [US3] 预填：按用户顺序取第一个 `ready` 且有链接的源；`owned`、`variant` 条目不预填 in `crates/lanrurugi-api/src/handoff/select.rs`
- [x] T034 [US3] `GET /download_queue/{id}/selection` 与 `POST /download_queue/{id}/selection`（校验 → 第二次 `exec_download` 带 `selection` → `create_children`；选中却没返回的条目建 `HandoffItemGone` 错误子项；插件失败回到 `AwaitingSelection` 并带错误）in `crates/lanrurugi-api/src/handoff/api.rs`，挂到 `crates/lanrurugi-api/src/download_queue.rs` 的路由
- [x] T035 [P] [US3] 单元测试：选择校验（未知条目、未知源、重复、空）、预填、已有判断（来源命中、卷号命中、variant）in `crates/lanrurugi-api/src/handoff/select.rs`、`owned.rs`
- [x] T036 [P] [US3] dlraw 下载插件：`url_pattern` 覆盖 `dlraw\.(to|tv|ac)`、`dl-raw\.ac` 与参数里追加的镜像域名；无 `selection` 解析 `#listDL` 返回 `options`（条目键 = 文件名去扩展名后的卷号段，`vNN`/`vNN-MM` 解析范围，字母后缀或重复标 `variant`，源 id 取 `dl-<域名>` 的主名）；有 `selection` 返回 `handoff`；`pluginOptions().handoff.source_order` in `plugins/download/dlraw.ts`
- [x] T037 [P] [US3] `deno test`：用保存的作品页 HTML 片段（只含合成标题，不含真实作品名）测条目、卷号范围、variant、源映射 in `tests/plugins/dlraw_test.ts`
- [x] T038 [US3] 选择窗口：条目 × 下载源表格（common-ui `Checkbox`、每行单选源）、列头状态（可用 / 账号未配置→跳登录设置 / 没有插件→禁用）、「已有」标记、快捷按钮「只选缺的卷」「全选」「按优先级重新填」、底部汇总、「下完自动建单行本」勾选 in `apps/frontend/src/pages/Upload/SelectionModal/`（`SelectionModal.tsx`、`SelectionTable.tsx`、`selectionState.ts`）
- [x] T039 [US3] 等待选择行：「等待选择：作品名」+「选择卷和来源」按钮 in `apps/frontend/src/pages/Upload/QueueItemRow.tsx`；hooks `useSelection`、`useSubmitSelection` in `apps/frontend/src/api/hooks.ts`
- [x] T040 [P] [US3] 「已有」「没有插件」列/格的颜色类加到 5 个主题文件末尾 in `apps/frontend/public/legacy/themes/{g,ex,modern,modern_red,modern_clear}.css`；文案 zh/en/ja in `apps/frontend/src/i18n/locales/{zh,en,ja}.json`

**Checkpoint**: 场景 5 实测通过（浏览器里打开选择窗口、控制台无 error）。

## Phase 6: User Story 4 — 分卷与解压（P2）

**Goal**: 分卷 / 带密码的条目下完合并解压入库。**Independent Test**: quickstart 场景 6。

- [x] T041 [P] [US4] `lanrurugi-unpack`：`list(path, password)`（`7zz l -slt`，读 `Encrypted`）、`extract(first_part, out_dir, password, timeout)`（`7zz x -y -o…`，`-mmt=` 取约 30% 核心且至少 1，低优先级、30 分钟超时、可取消；密码传法按 research R3 的结论）、错误分类（密码错 / 需要密码 / 格式不认识 / 工具缺失）；路径来自 `LANRURUGI_7ZZ`，缺省 `7zz` in `crates/lanrurugi-unpack/src/lib.rs`
- [x] T042 [P] [US4] 单元测试：用 7-Zip 输出样本测错误分类；工具缺失返回 `ToolMissing` in `crates/lanrurugi-unpack/src/lib.rs`
- [x] T043 [US4] `download_manager::unpack`：多分卷或有密码时，下载完成后 `PHASE_UNPACK` → 先查剩余临时空间（不足 → `UnpackNoSpace`）→ 解压到 `<temp>/handoff/<id>/out/` → 只有一个压缩包则入库它，否则把图片按入库排序打成不压缩 zip → 交给现有入库 → 成功后删整个工作目录；失败时保留分卷 in `crates/lanrurugi-api/src/download_manager/unpack.rs`，在子项流程中调用 in `crates/lanrurugi-api/src/handoff/child.rs`
- [x] T044 [US4] 同时解压最多 1 个（全局信号量），24 小时暂存清扫跳过 `Error` 状态子项的 `<temp>/handoff/<id>/` in `crates/lanrurugi-api/src/download_manager/unpack.rs`、现有清扫所在模块
- [x] T045 [US4] 实测场景 6（3 分卷加密包、错密码、只重下失败分卷）

## Phase 7: User Story 5 — 自动选择与订阅（P3）

**Goal**: 开启自动选择时不停顿；订阅追新条目。**Independent Test**: quickstart 场景 7。

- [x] T046 [US5] `handoff::auto_select(options, settings, owned)`：选卷策略 `missing`/`all`/`latest`（按卷号范围上界取最大）、每条目按顺序取第一个 `ready` 且有链接的源（其余 `ready` 源按顺序写入子项的 `fallback_sources`，供 T023 换源）、无可用源 → 该条目建 `NoPluginForUrl`/需要账号错误子项 in `crates/lanrurugi-api/src/handoff/select.rs`
- [x] T047 [US5] 结果是 `options` 且自动选择开 → 直接第二次调用并 `create_children`；队列项地址带 `#<key>` 时把可选项限制为这个条目（自动选择关时只含这一条进 `AwaitingSelection`）in `crates/lanrurugi-api/src/handoff/mod.rs`
- [x] T048 [P] [US5] 单元测试：三种策略、源回退、条目限定 in `crates/lanrurugi-api/src/handoff/select.rs`
- [x] T049 [P] [US5] dlraw 订阅插件：`listing_url` = 作品页，每条目一个候选（`source` = 规范作品页 + `#` + 条目键，`title` = 条目标签）in `plugins/discovery/dlraw.ts`，测试 in `tests/plugins/dlraw_test.ts`
- [x] T050 [US5] 插件选项接口读写 `handoff_*`，GET 附带 `handoff_sources`（状态同 T031）in `crates/lanrurugi-api/src/plugins.rs`；设置页：下载源优先级（`@dnd-kit/sortable` 拖动，带状态）、自动选择（common-ui `Switch`）、选卷策略（`RadioGroup`）in `apps/frontend/src/pages/PluginOptionsForm.tsx`
- [x] T051 [P] [US5] 文案 zh/en/ja in `apps/frontend/src/i18n/locales/{zh,en,ja}.json`
- [ ] T052 [US5] 实测场景 7

## Phase 8: Polish & Cross-Cutting

- [x] T053 [P] 接口文档 `docs/api/sidecar/handoff.yaml`（选择两接口、test-login、队列项与组的新字段、新错误种类），`mise run` 文档生成通过
- [x] T054 [P] `mise run docs-sdk` 重新生成 SDK 文档；插件开发指南补「转交流程」「可选项与选择」「分卷与密码」「测试按钮」「password 参数」并附 rapidgator / dlraw 示例 in 文档站插件指南
- [x] T055 [P] `docs/architecture.md`：下载流程图加转交与等待选择、`<temp>/handoff/` 目录、7-Zip 外部程序
- [x] T056 [P] `README.md`「能做什么」下载一节加一句：聚合站选卷选源、网盘会员下载、分卷解压；安装文档说明镜像已含 7-Zip、原生包 FreeBSD 需装 `7-zip`
- [x] T057 `.env.example` 增加 quickstart 用的 `TEST_RAPIDGATOR_*`、`TEST_DLRAW_WORK_URL`（值留空，说明未设时跳过）
- [x] T058 `mise run clippy`（含资源访问基线，修完 `mise run resource-baseline`）、`mise run fmt-check`、前端 `npx tsc -b` 与 eslint
- [ ] T059 quickstart 回归：普通 E-Hentai / chaika 下载、快速查看、本地文件夹上传建单行本

## Dependencies

- Setup（T001–T005）→ Foundational（T006–T012）→ 各用户故事。
- US1 与 US2 互不依赖，可并行；但 US2 的实测（T029）要用 US1 的 rapidgator 插件作为被转交方，或用测试网盘插件代替。
- US3 依赖 US2（确认选择后走 `create_children`）。
- US4 依赖 US2（子项流程）；与 US3 可并行（场景 6 用测试插件直接返回 `handoff`）。
- US5 依赖 US3（可选项、下载源状态、预填）。
- Polish 在想发布的那一阶段结束后做（阶段一发布只需 US1、US2 相关的文档条目）。

## Parallel Examples

- Foundational：T007、T008、T009、T010、T011、T012 各改不同文件，可同时做；T006 先行（T007 对照它）。
- US1：T016、T017、T018 是插件文件，与 T013–T015（Rust）并行；T019 等 T013、T015 的接口。
- US3：T036、T037（插件）与 T031–T035（Rust）并行；T038–T040（前端）等 T034 的接口形状（contracts/api.md 已定，可先按契约写）。
- US4：T041、T042 与 US3 的任何任务并行。

## Implementation Strategy

1. **MVP = 阶段一（US1 + US2）**：rapidgator 会员下载本身有用，转交机制随之就位；可作为 1.1.x 的一个小版本发布。
2. **阶段二按 US3 → US4 → US5**：US3 完成即可手动用聚合站（单文件条目）；US4 补上分卷；US5 接上订阅。
3. 每阶段结束跑 quickstart 对应场景，并在 `tasks.md` 末尾补 Implementation Record（做了什么、实测了什么、没实测什么）。

## Implementation Record（2026-12-21）

**做了什么**：tasks.md 里 T001–T051、T053–T058 的代码与文档；T029、T045 在开发容器里实测（见下）。未勾的
T052（订阅真实跑一轮）、T059（回归）留待部署验证。

**实测过的（开发容器，重建后）**
- 7-Zip：镜像里 `/usr/local/bin/7zz` 为 26.00，启动日志 `sevenzip=/usr/local/bin/7zz`。
- 插件列表载入 `login/rapidgator`、`download/rapidgator`、`download/dlraw`、`discovery/dlraw`。
- 测试登录：没配账号 → `Rapidgator account is not set up`；填假账号后接口只回 `{"set":true}`，提交占位保留原密码，
  测试按钮先保存再测，显示站点原话「Wrong e-mail or password」。浏览器里密码框显示「已设置（留空保持不变）」。
- 转交（场景 4，用开发环境的两个测试插件，未提交）：组头变 `handed_off`，四个子项各自成行；无插件的链接
  → `no_plugin_for_url`；转给 rapidgator（无账号）→ 「需要先配置 Rapidgator 账号」并带登录设置链接。
- 分卷与密码（场景 6）：5 个分卷的 7z（一个带密码、头部加密，一个不带）都下完、合并解压、入库为 6 页的档案，
  来源为 `<页面>#<键>`，`<temp>/handoff/` 清空；错密码 → `archive_password_wrong`，分卷保留，重试**一次都没
  重新下载**（文件服务日志 0 次请求）。
- dlraw 真实作品页：20 个条目，重传版标 `variant` 默认不勾，6 个网盘中 rapidgator「可用」（假账号）其余「没有插件」；
  浏览器里选择窗口打开，快捷按钮、取消正常，控制台没有新错误；提交一项后组头 + 子行分组正确。
- 自动选择：插件设置开关保存后服务端读回一致；带 `#v16` 的地址直接只取 v16、按优先级选 rapidgator，不停下等选择。

**没实测的**
- 真实 rapidgator 会员下载（没有会员账号）、令牌过期重登（`relogin`）、免费账号提示；
- 订阅插件真实跑一轮（`discover`）、自动选择时一个源镜像用尽后换下一个源（`switch_source`）；
- 原生安装包里的 7-Zip（macOS / FreeBSD / Linux aarch64 只在 release CI 里构建）；
- api crate 的新单元测试（handoff、select、owned、child、unpack 模块的测试）只编译过，未在本机执行，交给 CI。

**与 plan.md 的出入**
- 插件测试放在 `tests/plugins/`，不是 `plugins/` 下。
- 下载源判断要一个链接，所以 `HandoffOptions.sources` 与 `pluginOptions().handoff` 都带 `sources[{id,name,sample_url}]`
  （plan 写的是 `source_order`）。
- 7-Zip 的密码从标准输入传，不上命令行（research R3 的待验证项，已验证可行）；Linux 用官方静态版 `7zzs`。
- 订阅插件不能导入下载插件文件（插件沙箱只许读自己的文件），解析代码复制了一份，测试比对两份结果一致。
- 选择窗口与组头没有新增颜色，「已有」「重传版」用文字徽标，5 个主题文件无需改动（T040）。
- 实测中发现：坏掉的插件（当时的订阅插件）每次都会拖慢插件匹配，转交建子项一度要一分多钟；修好后 1 秒。

**之后补上的（2026-12-22，按实际使用反馈）**
- 选择窗口：自动弹出、多个作品页用上方箭头翻页、「全不选」；「已在队列」徽标（之前转交过、还没失败的项默认不勾）。
- 追加卷：组头的「+」让原组头回到等待选择，用转交时留下的选项直接弹窗（不再读页面）；选中的项并进原组，
  原组已建单行本的话新卷补进那本；「取消追加」恢复原状。转交前没留选项的旧组头当场读页面，读失败组头不变。
- 下载顺序：同时开始的行按队列顺序占用站点名额（下载管理器的「进场」队伍）；一组子项的 position 按页面顺序错开。
- 建单行本：最后一个文件入库时立即按组内顺序建成，AI 排序和章节名之后补上（本地文件夹同样）。
- DLRAW 站点偶发 400：插件按 2s / 5s / 10s 重试。
- 实测：追加卷（两次选择并进同一组、取消追加）、选择窗口弹出；下载顺序与即时建单行本只编译和写了单元测试，未用真实多卷下载复测。
