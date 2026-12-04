# Feature Specification: 不再兼容 LANraragi

**Feature Branch**: `feat/033-drop-lanraragi-compat`

**Created**: 2026-12-04

**Status**: Draft

**Input**: issue #445（m0）。用户 2026-12-04：「本app本来就不需要兼容lanraragi吧……相关兼容性专属的数据都不应该保留，只要能导入lanraragi的数据就行了，至于lanraragi能不能读取我的数据那不用考虑」；追问后确认只支持导出文件导入、第三方兼容接口不再保证；「445要一个版本完成。我希望是beta15」。宪法已为此修订到 2.0.0（Principle I「用户数据延续，不是兼容 LANraragi」、Principle II「接口由本项目自主」）。

## 背景

LANrurugi 起步时按「直接接手 LANraragi 的 Redis、LANraragi 也能读回来」设计，于是：存储里写了只给旧版看的副本、留了为退回旧版准备的备份键，运行时代码里到处是「读到旧格式也能用」的分支，接口形状也被旧版契约钉住。按新的宪法，这些都不再需要；唯一要守住的是**已有的库升级时一条数据都不能丢**。

### NAS 实际状况（beta.14，2026-12-04 只读盘点）

作者 NAS 上的 `lanrurugi-beta` 是本规格实际要升级的库。用 Redis 只读脚本与宿主机上逐个读取档案文件前 512 KB（最低 I/O 优先级）统计：

| 项目 | 数量 | 说明 |
|---|---|---|
| 档案记录 | 11,020 | db0 |
| 标签仍是旧逗号字符串的记录 | **11,020（全部）** | 新格式只在记录被改写时才写入，没改过的都还是旧格式 |
| 档案 ID 仍是旧算法（前 512 KB 的 SHA-1） | **0** | 11,020 个全部与新算法（加文件大小）一致，文件全部可读 |
| 书签仍是 031 之前的旧格式 | 17 个书签 + 2 个书签名 | `LANRURUGI_BOOKMARKS` / `LANRURUGI_BOOKMARK_NAMES`；031 的转换还没在 NAS 上跑过 |
| 031 回退备份键 | 不存在 | `LANRURUGI_BOOKMARKS_BACKUP_031` 等 |
| 重复分组旧格式副本 `LRR_DUPLICATE_GROUPS` | 596 条，约 109 KB | 与本程序自己的 `LANRURUGI_DUP_GROUPS`（596 条）内容重复 |
| 标签迁移遗留 `LANRURUGI_AUTO_TAGS` | 不存在 | |

### 代码盘点（只为兼容存在的东西）

| 类别 | 位置 | 处理 |
|---|---|---|
| 兼容专属数据 | 重复分组同时写 `LRR_DUPLICATE_GROUPS`（`duplicates/mod.rs` 的 `LEGACY_GROUPS_KEY`、`legacy_composite`），以及只读它的旧接口 `GET /database/duplicates`（前端的 `useDuplicates` 已无人调用） | 不再写；升级时删键；删旧接口 |
| 兼容专属数据 | 031 书签转换写的回退备份 `LANRURUGI_BOOKMARKS_BACKUP_031`、`LANRURUGI_BOOKMARK_NAMES_BACKUP_031` | 不再写；升级时删键（转换前的全量快照取代它们） |
| 运行时旧格式读取 | 标签逗号字符串：`TagList::from_stored` 读不懂 JSON 时退回按逗号解析 | 运行时只认 JSON；升级时全部转换 |
| 运行时旧格式读取 | 031 之前的书签形状：`migrate_legacy` 在每次启动时检查 | 并入统一的升级转换 |
| 一次性工具 | `migrate-tags` 子命令（`tag_migration.rs`） | 并入统一的升级转换，删除子命令 |
| 旧档案 ID 算法 | `legacy_id` 的运行时使用：`scanner/verify.rs` 按旧算法匹配文件、`full_scan.rs`、`api/archives.rs` 的旧 ID 判断、`storage/rebuild.rs` 与 `rebuild-index` 子命令的改键流程 | 运行时不再认旧算法；升级时一次性检查并改键（NAS 实测 0 个） |
| 直接接手旧 Redis | `bootstrap.rs` 等处「指向现有 legacy 库」的设计与说明 | 改为只支持导出文件导入 |
| 旧版风格接口 | `/api/minion/{id}`、`/minion/{id}/detail`、`/minion/{name}/queue`；前端 `waitForJob` 借用了 `/minion/{id}` 轮询任务 | 任务状态并入 `/api/jobs/{id}`，删除 `/minion/*` |
| 接口文档来源 | `lanrurugi-api-docgen` 以 `docs/api/legacy-openapi.yaml` 作为约 55 个共用路径的字段说明来源 | 说明改由本项目自己的 sidecar 提供，删除对旧文件的依赖 |

**不在本次范围**（经核对不属于兼容数据或兼容分支）：

- 本程序自己在用、只是沿用了 `LRR_` 键名的键（`LRR_CONFIG`、`LRR_TITLES`、`LRR_UNTAGGED` 等）。`LRR_TITLES` 承担按标题排序、统计总数、标题匹配，由 #444（tantivy）整体替换。
- 目录 `toc` 的存储形状：它沿用了 LANraragi 的「页码→名字」映射，但只有这一种形状、没有新旧两套读取分支，不是兼容分支，不改。
- 现有接口的字段形状（例如响应里逗号拼接的 `tags`）：宪法允许以后按需修改，本次不主动改，避免与前端改动搅在一起。
- 从 LANraragi 导出文件导入（`backup/import_legacy.rs`）：保留，是唯一的接手入口；导入时就写成本程序的格式。

## User Scenarios & Testing *(mandatory)*

### User Story 1 - 升级到 beta.15 后库完好、旧格式一次转完 (Priority: P1)

作者把 NAS 从 beta.14 升到 beta.15。服务启动时先自动做一份全量快照，再把库里残留的旧格式数据一次性转成新格式、删掉兼容专属的键，然后才开始接收请求。打开书库，所有档案、标签、阅读进度、书签、分类、单行本都和升级前一样。

**Why this priority**: 这是本特性唯一不能出错的地方——宪法 Principle I 的核心就是升级不丢数据，而 NAS 上 11,020 条记录全部要转换。

**Independent Test**: 用 NAS 数据的副本（全量快照恢复到测试 Redis）启动新版本，对比转换前后每条记录的标签集合、进度、书签、分类成员，应完全一致；再次启动不再做任何转换。

**Acceptance Scenarios**:

1. **Given** 一个标签全是旧逗号格式、书签是 031 之前格式的库，**When** 新版本启动，**Then** 启动日志先报告写好的快照位置，再报告每类转换的数量；转换完成前不接受请求；完成后库里不再有旧格式标签与旧格式书签。
2. **Given** 转换完成的库，**When** 再次启动，**Then** 检测到已是新格式，不再写快照、不再改写任何记录，启动时间与平时相同。
3. **Given** 转换过程中途被中断（断电、容器被停），**When** 再次启动，**Then** 从头再检查一遍，已转换的记录不重复改写，未转换的继续转换，最终结果与一次跑完相同。
4. **Given** 升级前的库，**When** 转换完成，**Then** 每个档案的标签集合（包括手动标记）、入库时间、阅读进度、书签（页、名字、时间）、分类成员、单行本成员、图章与转换前一致；只有存储写法变了。

---

### User Story 2 - 兼容专属的数据和代码消失 (Priority: P1)

升级之后，Redis 里不再有只给 LANraragi 看的副本和只为退回旧版准备的备份键；以后的代码只读新格式，不再有「读到旧格式也能用」的分支。

**Why this priority**: 用户的方向本身；也是 Redis 轻量化与后续改动（#444）的前提。

**Independent Test**: 升级后在 Redis 里查不到 `LRR_DUPLICATE_GROUPS`、`LANRURUGI_BOOKMARKS_BACKUP_031`、`LANRURUGI_BOOKMARK_NAMES_BACKUP_031`、`LANRURUGI_BOOKMARK_NAMES`；跑一次重复扫描后也不会再出现 `LRR_DUPLICATE_GROUPS`；代码里不再存在运行时的逗号标签解析回退、旧 ID 匹配和 031 之前书签的读取。

**Acceptance Scenarios**:

1. **Given** 升级完成，**When** 运行重复档案扫描，**Then** 只写本程序自己的分组键，旧格式副本不再出现，重复档案页面正常显示分组。
2. **Given** 运行时读到一条标签不是 JSON 的档案记录（例如被外部工具写坏），**When** 读取，**Then** 不按逗号格式去猜，而是报告该记录损坏（日志与诊断事件），并且不会因为这次读取把原值覆盖掉。
3. **Given** 新版本，**When** 查看命令行帮助，**Then** 不再有 `migrate-tags`、`rebuild-index` 子命令。

---

### User Story 3 - 只从导出文件接手 LANraragi (Priority: P2)

一个 LANraragi 用户想换到 LANrurugi：在 LANraragi 里导出 JSON 备份，在 LANrurugi 的「备份/还原 → 从 LANraragi 导入」里导入。导入得到的数据从一开始就是本程序自己的格式（标签 JSON、新算法 ID），之后的运行不需要任何兼容处理。文档与界面不再提「把 LANrurugi 指向 LANraragi 的 Redis」。

**Why this priority**: 唯一保留的接手路径，但它已经存在，本次只需确认导入结果是新格式、并改文档。

**Independent Test**: 用 LANraragi 导出样本导入到空库，检查所有档案记录的标签是 JSON 形式、ID 为新算法；README 与对比文档里不再出现「直接接手 Redis」「可退回 LANraragi」的说法。

**Acceptance Scenarios**:

1. **Given** 一份 LANraragi 导出文件，**When** 导入，**Then** 写入的记录全部是新格式，导入后运行时无需转换。
2. **Given** README、`docs/comparison-with-lanraragi.md`、`docs/architecture.md`、CLAUDE.md，**When** 阅读，**Then** 接手方式只写「导入导出文件」，第三方客户端兼容与退回旧版的说法已移除或改为「不保证」。

---

### User Story 4 - 接口由本项目自己定义 (Priority: P2)

本程序自己的任务轮询不再借用旧版风格的 `/minion/*` 路径；接口文档的字段说明全部来自本项目自己的说明文件。删除的接口写进发版说明。

**Why this priority**: 宪法 Principle II 修订的直接落地；`/minion/*` 被前端使用，必须先迁移再删除。

**Independent Test**: 上传、导入等需要等待后台任务的操作照常完成（前端改用 `/api/jobs/{id}` 轮询）；`/api/minion/*` 返回 404；接口文档生成不再读取旧版 OpenAPI 文件，生成的文档里原本来自旧文件的字段说明仍然完整。

**Acceptance Scenarios**:

1. **Given** 新版本，**When** 发起一个要等待后台任务的操作（如上传后的处理、全量重建缩略图），**Then** 前端通过 `/api/jobs/{id}` 拿到状态并正常结束。
2. **Given** 接口文档生成，**When** 旧版 OpenAPI 文件被删除，**Then** 生成成功，原来约 55 个共用路径的说明都还在。
3. **Given** 发版说明，**When** 生成 beta.15 的更新说明，**Then** 写明删除了 `/api/minion/*`、`GET /database/duplicates` 以及「不再支持直接接手 LANraragi 的 Redis」。

### Edge Cases

- **快照失败**（磁盘满、快照目录不可写）：不做任何转换，启动失败并说明原因——没有备份就不改数据。
- **库里有旧算法 ID 的档案**（NAS 为 0，但其他较早接手 LANraragi Redis 的库可能有）：一次性检查要读每个档案文件的前 512 KB；文件读不到的档案保持原样并在报告里列出，不能因为读不到就删记录。改键要连同分类、单行本成员、书签、图章、阅读进度、搜索索引一起改；缩略图与页面指纹按 ID 存放，改键后按需重新生成。
- **改键后与已有记录撞 ID**（新 ID 已被另一条记录占用，即两条记录指向内容相同的文件）：两条都原样保留，旧 ID 记录列入报告（`ids_taken`），交给重复档案页处理；不自动合并，避免在启动时替用户做取舍。
- **标签字段本来就为空或缺失**：转换后是空列表，不报错。
- **逗号格式标签里含有会被新规则合并的值**（重复的 `date_added`、空值）：转换按现行 `TagList` 规则处理（单值命名空间留最新、去掉空值），与运行时读到时的结果一致，报告里计数。
- **书签旧格式里有新格式记录同时存在**（部分转换过）：逐条判断，只转换旧形状的条目。
- **旧版本（beta.14 及更早）在转换后的库上运行**：不支持；发版说明写明升级后不能直接退回旧版，要退回只能恢复升级时自动做的快照。
- **从 LANraragi 导出文件导入到已有数据的库**：沿用现有导入行为，本次不改。

## Requirements *(mandatory)*

### Functional Requirements

**升级转换**

- **FR-001**: 服务（`serve`）在接受任何请求、启动扫描与后台任务之前，MUST 检查库里是否还有需要转换的旧格式数据；有则先完成转换，没有则不做任何写入。
- **FR-002**: 需要转换时，MUST 先自动写一份全量快照（沿用 028 的快照机制，标注为升级前快照），快照写成功后才开始改数据；快照失败则不改任何数据，启动失败并给出原因。
- **FR-003**: 转换 MUST 覆盖：标签逗号字符串 → JSON（按现行 `TagList` 规则）；031 之前的书签形状 → 031 的记录形状（并入书签名）；删除 `LRR_DUPLICATE_GROUPS`、`LANRURUGI_BOOKMARKS_BACKUP_031`、`LANRURUGI_BOOKMARK_NAMES_BACKUP_031`、`LANRURUGI_BOOKMARK_NAMES`、`LANRURUGI_AUTO_TAGS`（存在时）。
- **FR-004**: 转换 MUST 检查旧算法 ID 的档案：一次性读取每个档案文件前 512 KB，按新算法算出 ID；与记录 ID 不同且等于旧算法 ID 的，连同所有引用一起改键（见 Edge Cases）。这项检查只在首次升级时做一次，完成后留下标记，以后启动不再读文件；读文件的并行度 MUST 遵守项目的 CPU 上限（约 30% 核心）。
- **FR-005**: 转换 MUST 幂等：已是新格式的数据不改写；中途中断后重跑结果相同。
- **FR-006**: 转换 MUST 在日志里报告：快照位置、各类转换数量、跳过与无法处理的条目（含原因）、总耗时；结果同时记进活动记录。
- **FR-007**: 转换前后每个档案的标签集合与手动标记、入库时间、阅读进度、书签、分类与单行本成员、图章 MUST 一致（只有写法改变）。

**运行时只认新格式**

- **FR-008**: 运行时读取档案标签 MUST 只接受 JSON 形式；读到其它形式时报告损坏（日志 + 诊断事件），不按逗号猜，且任何写入都不得在不知道原值的情况下覆盖该字段。
- **FR-009**: 运行时 MUST NOT 再读取 031 之前的书签形状，MUST NOT 再按旧算法 ID 匹配文件或判断记录。
- **FR-010**: 重复扫描 MUST 只写本程序自己的分组键。
- **FR-011**: MUST 删除 `migrate-tags`、`rebuild-index` 子命令及只为它们存在的代码。
- **FR-012**: 不再支持把本程序直接指向 LANraragi 的 Redis；启动与文档中关于此的特判和说明 MUST 移除。

**接口与文档**

- **FR-013**: 前端等待后台任务 MUST 改用 `/api/jobs/{id}`（返回任务状态），`/api/minion/*` MUST 删除；`GET /database/duplicates` 与前端未使用的 `useDuplicates` MUST 删除。
- **FR-014**: 接口文档生成 MUST NOT 依赖 `docs/api/legacy-openapi.yaml`；原来由它提供的、仍然存在的路径的说明 MUST 改由本项目的 sidecar 提供，生成结果中这些路径的说明不得缺失。
- **FR-015**: README、`docs/comparison-with-lanraragi.md`、`docs/architecture.md`、CLAUDE.md、`docs/dev/` 中关于沿用旧版 Redis、兼容第三方客户端、可退回旧版的说法 MUST 改为新方向。
- **FR-016**: beta.15 的更新说明 MUST 写明：不再支持直接接手 LANraragi 的 Redis；删除的接口；升级后不能直接退回旧版本（只能恢复升级前快照）。

### Key Entities

- **升级前快照**：升级转换开始前自动写的全量快照文件，位于数据目录的快照位置，标注为升级前快照；是升级后退回的唯一途径。
- **升级标记**：记录「033 升级转换（含旧 ID 检查）已完成」的标记，使以后启动只做廉价的格式检查。
- **转换报告**：一次升级转换的结果：快照位置、各类转换数、跳过/失败条目、耗时；写日志并记活动。

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: NAS 的库（11,020 个档案）升级后，旧格式标签记录 0 条、旧格式书签 0 个，兼容专属的键 0 个；每个档案的标签集合、进度、书签、分类与单行本成员与升级前逐条一致（以快照比对）。
- **SC-002**: NAS 首次升级（含快照、11,020 条标签转换、一次性旧 ID 检查）在 15 分钟内完成；之后每次启动的升级检查不超过 1 秒。
- **SC-003**: 升级完成后再次启动，不写快照、不改写任何记录。
- **SC-004**: 代码库中不再有运行时的逗号标签解析回退、031 之前书签读取、旧算法 ID 匹配，以及 `migrate-tags`、`rebuild-index` 子命令；`LRR_DUPLICATE_GROUPS` 不再被写入。
- **SC-005**: 上传、导入、重建缩略图等需要等待后台任务的操作在新版本中全部正常完成；`/api/minion/*` 返回 404。
- **SC-006**: 接口文档在删除旧版 OpenAPI 文件后照常生成，原共用路径的说明全部保留。

## Assumptions

- 需要升级的现有库只有作者 NAS 上的 `lanrurugi-beta`（以及可能存在、情况相同的少量测试部署）；盘点数据以 NAS 为准。
- 旧算法 ID 检查即使 NAS 实测为 0 也要做：其他较早直接接手 LANraragi Redis 的库可能有，而 Principle I 要求升级不丢数据；它只在首次升级时读一遍文件。
- 028 的全量快照机制可以在启动早期、接受请求前调用；快照包含所有 Redis 库。
- `TagList` 现行规则（单值命名空间留最新、空值去掉、入库时间必有）在转换时应用，与运行时读到旧格式时的结果一致，因此转换不改变用户看到的标签。
- 不改现有接口的字段形状；前端与接口同仓库发布，删除的接口只有本程序自己和已无人调用的代码在用。
