# Research: 039 下载插件之间转交链接

调研日期 2026-12-21。外部站点的结论来自当天实际请求，不来自记忆。

## R1 · 转交怎么接进现有下载流程

**现状**：`plugins.rs::start_download` 调一次插件的 `exec_download`，解析成 `PluginDownloadResult`
（`downloads[]` / `file_path` / `error` 三选一），再交给 `run_managed_downloads` 走字节级下载、域名并发与限速、
断点续传、入库。插件按 `resolve_download_plugin_for_url`（只看 download 类插件，按用户拖动的优先级、`url_pattern`
匹配）找；登录信息由 `with_login_cookies` 在每次调用前按 `login_from` 取（结果缓存 180 天）。

**决定**：`DownloadResult` 增加第四、五种互斥结果：

- `handoff: HandoffItem[]` —— 要转交的条目。每个条目对应一个**子队列项**，条目里可以有多个分卷（`parts[]`），每个分卷
  一个链接加备用镜像。
- `options: HandoffOptions` —— 先给可选项，等选择（R5）。

转交条目不在原队列项里下载，而是变成子队列项：每个子项照常有自己的状态、进度、暂停 / 停止 / 重试、错误链接，
现有的队列机器全部复用。子项的 `plugin_namespace` 是按其链接匹配到的网盘插件，启动时调用的是那个插件的
`exec_download`（自然带上它自己的 `login_from`），所以网盘账号从头到尾不经过聚合站插件（FR-005）。

**只转交一层**：子项带 `handoff` 字段；子项启动时插件若又返回 `handoff` 或 `options`，按
`QueueError::HandoffTooDeep` 失败。匹配到的插件就是发起转交的插件本身时同样拒绝。

**找不到插件**：建子项时就解析；解析不到的条目仍建子项，但直接处于 `Error`（`QueueError::NoPluginForUrl`），这样它在
父行下可见、可删，其他条目照常（FR-004）。

**备选方案**：
- 在原队列项里循环调用网盘插件、只显示一条进度 —— 拒绝：一卷失败会拖累整项，重试粒度太粗，也无法逐卷链接到出错插件的设置。
- 插件 SDK 提供 `callPlugin()` 让聚合站直接调网盘插件 —— 拒绝：issue 的设计原则（账号隔离、网络权限、可替换）。

## R2 · 父行、子行与自动建单行本

**现状**：本地上传的文件夹已经有完整的「一组队列项 + 全部完成后建单行本」机制：`lanrurugi_storage::upload_folders`
（`UploadFolder{total, done, make_tankoubon, state, archives[i]}`）、队列项上的 `upload_folder: {id, index}`、
`api::upload_folders::file_finished` 在最后一个完成时建单行本、前端 `FolderUploadRow` 渲染可展开的组头。

**决定**：转交组复用这套记录，`UploadFolder` 增加 `kind`（缺省 `local`，新值 `handoff`）、`source_url`（聚合站作品页）
和 `plugin`（聚合站插件）。原来那条队列项（聚合站作品页）保留为组头：状态改为新的 `HandedOff`（只用于显示，不可启动），
`upload_folder` 指向同一个组；子项按条目顺序编 `index`。组头删除 = 删除整组（子项各自按现有删除逻辑清理暂存文件）。
「下完自动建单行本」就是组的 `make_tankoubon`，结果与文件夹上传完全一致（FR-018）。

**备选方案**：新建一套「转交组」记录 —— 拒绝：建单行本、计数、前端分组展开都要再写一遍；分享导入的分组是另一种
（按 `share_import_id`、导入记录自带归档列表），形状不合。

## R3 · 分卷与解压：用 7-Zip 子进程

**现状**：扫描器用 libarchive（`libarchive2-sys`，静态链接）读 zip/rar/7z。libarchive **不能解密** RAR（4/5）和
7z 的加密包，也不能把分卷当一个包读（RAR 分卷需要 `archive_read_open_filenames` 且只支持部分格式）。镜像里没有
`unrar`/`7z`（`Dockerfile` 第 274 行的注释说明当年刻意去掉了外部解压程序）。

**决定**：随程序带官方 7-Zip 命令行 `7zz`（7-Zip 25.x，Linux x86_64/arm64 与 macOS 用 7-zip.org 的官方构建，固定版本与
sha256；FreeBSD 依赖系统包 `7-zip`）。7-Zip 能解 RAR4/RAR5（含加密、分卷）、7z（含 AES、`.7z.001` 分卷）、zip 分卷。
调用放进一个新的资源所有者模块（`crates/lanrurugi-unpack`，在 `scripts/resource-access/owners.toml` 登记为子进程所有者），
`install_layout` 填 `LANRURUGI_7ZZ`，`capabilities::log_summary` 报告是否找到。

**什么时候解压**：只有「一个条目有多个分卷」或「条目带密码」才解压；单个不加密的 rar/zip/7z 照旧直接入库（libarchive 能读）。
解压到 `<temp>/handoff/<item>/`，计入 `tempmaxsize`；解压后若只得到一个压缩包（套娃），直接入库这个内层包；否则把图片
（按入库的同一排序规则）打成不压缩的 zip 入库。入库成功后删除分卷和解压目录（FR-019、FR-022）。

**密码怎么传**：`-p<密码>` 会出现在进程列表里。实现时先验证 7-Zip 在非交互模式下能否从标准输入读密码（`-p` 不带值时它向终端提问）；
能则走标准输入，否则用命令行参数并接受风险——容器里只有本服务的进程，原生包则只在本机用户之间可见，密码本身也是公开页面上的文字。

**CPU 限量**：7-Zip 默认用满所有核心，按项目规则传 `-mmt=<约 30% 核心，至少 1>`。

**密码错误识别**：7-Zip 退出码 2 且标准错误含 `Wrong password` → `QueueError::ArchivePasswordWrong`；加密却没给密码 →
`ArchivePasswordRequired`（先用 `7zz l -slt` 看 `Encrypted = +`）。

**备选方案**：
- `unrar` —— 非自由许可，且只解 rar。
- libarchive 加密码 —— 只支持 zip 的 ZipCrypto/AES，rar/7z 加密不支持。
- 纯 Rust（`unrar` crate 绑定 / `sevenz-rust`）—— rar 绑定仍是 unRAR 源码，7z 库不支持 rar。

## R4 · 分卷怎么下载与重试

**决定**：一个子项的多个分卷用现有的「多资源下载」（`downloads[]` 多元素）：启动时对每个分卷调用一次网盘插件拿真实地址，
得到 N 个 `DownloadRequest`，下载到子项的暂存目录，`bundle_as_archive` 关闭（分卷不能再打包）。子项记录每个分卷是否已完整下载
（`handoff.parts[i].done` + 暂存文件长度），重试时跳过已完成的分卷（FR-021）。全部完成后进入新阶段 `PHASE_UNPACK`
（「合并解压」），再进入现有入库。

**镜像**：每个分卷的 `mirrors` 依次尝试：网盘插件对当前链接返回错误（文件不存在、链接失效）或传输失败时换下一个（FR-026）。

## R4b · 换源（FR-026）

自动选择时，子项除了选中的源，还记下其余「可用」的源（按优先级）。当前源某个分卷的镜像全部失败，子项用下一个源重新请组头插件给出这个条目的
`handoff`（带 `selection: [{item, source}]` 的一次 `exec_download`），换掉 `parts` 后继续；已完成的分卷只有同一源时才保留。手动选择的子项不换源，
失败后由用户在选择窗口里重选。

## R5 · 等待选择

**现状**：`DownloadQueueState::AwaitingRevisionConfirmation` 已是「插件跑过、等用户决定、不可普通启动、经专门接口继续」的先例
（`pending_revision_confirmation` + `.../confirm-older`）。

**决定**：新增状态 `AwaitingSelection`，队列项上存 `pending_selection: HandoffOptions`（插件返回的可选项，原样）。
`GET /download_queue/{id}/selection` 返回可选项加上程序算出的**下载源状态**和**已有标记**（R6）；
`POST /download_queue/{id}/selection` 带 `{choices: [{item, source}], make_tankoubon}`，程序再调一次插件的 `exec_download`，
参数里多一个 `selection`，插件按选择返回 `handoff`。这次调用同时确认链接是否仍有效（spec 边界情况「等待选择放了很久」）。

**下载源状态（FR-014）**：每个下载源（插件给的 `id`，如 `rapidgator`）取该列任意一个链接，走 `resolve_download_plugin_for_url`：
- 找不到 → `no_plugin`；
- 找到且插件没有 `login_from`，或其登录插件所有 `required` 参数都已填 → `ready`；
- 否则 → `needs_account`，附登录插件的命名空间供前端跳转。

**自动选择（FR-024）**：程序实现，不交给插件：按选卷策略选条目，每个条目按优先级取第一个 `ready` 且有链接的源。
设置存在插件选项里（`PluginOptionsResult.handoff` 声明默认下载源顺序，用户覆盖存 `plugin_options` 仓库，与域名规则覆盖同一处）。

## R6 · 「已有」怎么判断

**决定**：子项入库时档案的 `source:` 写成 **作品页地址 + `#` + 条目键**（插件给的稳定键，如 `v05`），而不是网盘链接
（网盘链接对用户无意义，也会换镜像）。打开选择窗口时，对每个条目查来源登记（`SourceAlreadyImported` 所用的同一登记）
是否有这个来源 → `owned`。其他来源的同名卷：条目若给了卷号范围，书库里标题（去掉发行标记后）与作品名一致且卷号相同的档案也标
`owned`，属于尽力而为（FR-016）。

## R7 · 网盘令牌过期

**现状**：登录结果缓存 180 天（`LOGIN_CACHE_TTL`），只有改设置或重启才失效。rapidgator 的令牌会过期（接口返回
`401 Session not exist`），按现状会连续失败半年。

**决定**：`PluginError` 增加 `relogin?: boolean`。下载插件返回带 `relogin: true` 的错误时，程序清掉该插件登录插件的缓存项、
重新登录并重试一次；第二次仍失败才把错误写到队列项上。

## R8 · 账号密码不外泄

**现状**：插件参数只有 `string`/`bool`/`int` 三种，`GET /plugins/settings` 原样返回，活动记录的
`execution_parameters`（`named_plugin_parameters`）也原样写入。

**决定**：参数类型增加 `"password"`：
- 前端用密码输入框；`GET /plugins/settings` 对已保存的值只返回 `{"set": true}`，不返回内容；`PUT` 收到这个占位就保留原值。
- `named_plugin_parameters` 把 `password` 类型的值写成 `"***"`；诊断与日志同理。
- 账号只交给声明了该参数的插件自己（`customargs` 本来就按插件存）。

## R9 · 「测试」按钮

**决定**：登录插件可导出 `testLogin(args)`，在 `capabilities` 里声明 `"test_login"`；返回
`{ ok: boolean, message?: string, details?: {label, value}[] }`（rapidgator：账号类型、到期时间、剩余流量）。
`POST /plugins/test-login?namespace=…`，只对登录会话开放（`route_policy.csv` 对两种令牌与访客 deny，与 038 一致）。
测试用的是**已保存**的设置，前端先保存再测。

## R10 · rapidgator 官方接口（2026-12-21 核实 `rapidgator.net/article/api/user`、`/file`）

- `GET /api/v2/user/login?login=&password=[&code=]` → `{response:{token, user:{is_premium, premium_end_time,
  traffic:{total,left}}}, status, details}`；错误 `401 Login or password is wrong`、`Invalid auth code`。
- `GET /api/v2/user/info?token=` → 同一 `user` 结构。
- `GET /api/v2/file/download?file_id=&token=` → `{response:{download_url, delay}}`；`404 File not found`；令牌失效
  `401 Session not exist`。`delay > 0` 表示免费账号要等待，按「需要会员账号」处理。
- 文件链接形如 `https://rapidgator.net/file/<32位十六进制>/<文件名>.html`，也有 `rg.to` 短域名；`file_id` 取那段十六进制。
- 2FA 码是一次性的，无法保存；开启 2FA 的账号登录插件返回明确错误（「请关闭两步验证或使用应用专用密码」以站点实际支持为准），
  不在范围内硬做。

登录插件返回 `headers: {"x-lrr-rapidgator-token": token}`（只作为参数交给下载插件，程序不会把它附到任何请求上），
另带 `x-lrr-rapidgator-premium`。真实下载地址（`pr*.rapidgator.net`）由程序下载，插件的网络权限只需 `rapidgator.net`。

## R11 · 参考聚合站 dlraw（2026-12-21 核实）

- `dlraw.to` 首页已把链接全部指向 `ww1.dlraw.tv`：**域名会轮换**。插件的 `url_pattern` 覆盖 `dlraw\.(to|tv|ac)` 等已知域名，
  并在插件参数里允许用户追加镜像域名（网络权限同时声明）。
- 作品页 `https://ww1.dlraw.tv/ダウンロード/<作品名>/`，下载区是静态 HTML 表格 `#listDL`：每行 `<td class="title">` 是一个文件名
  （`Chojin X v01-02.rar`、`Chojin_X_v05.rar`、`Chojin_X_v08A.rar`），同一行有 6 个网盘
  （katfile、rapidgator、frdl、dailyuploads、turbobit、uploady），每个网盘一个链接，`<span id="dl-<域名>">`。
- **一行不一定是一卷**：有卷号范围（`v01-02`）、同一卷的重传版（`v01-04b`、`v08A`）和重复行。所以选择窗口的「行」是插件给出的
  **条目**（一个文件或一组分卷），条目带解析出的卷号范围；「已有」「只选缺的卷」按卷号范围判断。
- 这个站点实测是单文件 rar、没有解压密码；分卷与密码字段为其他聚合站准备，测试用自制的分卷加密包。
- 页面不需要登录、没有 Cloudflare 挑战；解析不需要执行脚本。

## R12 · 订阅

**现状**：订阅由 `discovery` 插件（`plugins/discovery/`）的 `discover` 给候选（`source` 已规范化），程序按来源登记去重后入队，
入队时用 `resolve_download_plugin_for_url` 找下载插件。

**决定**：dlraw 提供一个 discovery 插件：`listing_url` 是作品页，每个条目一个候选，`source` = 作品页 + `#` + 条目键（与 R6 同一写法，
所以已下过的条目天然被去重）。入队后队列项的地址带 `#条目键`；下载插件返回 `options` 时，程序把可选范围限制在这个条目，
开启自动选择就直接选、否则进入「等待选择」（FR-025）。

## R13 · SDK 版本

新增字段都是可选的，旧插件不受影响：`SDK_VERSION` 2.7.0 → **2.8.0**，`mise run docs-sdk` 重新生成文档。
