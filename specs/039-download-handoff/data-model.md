# Data Model: 039 下载插件之间转交链接

插件交换的结构见 [contracts/plugin-handoff.md](contracts/plugin-handoff.md)，接口见 [contracts/api.md](contracts/api.md)。
这里只写程序存什么、状态怎么走。

## 队列项（`lanrurugi_storage::download_queue::DownloadQueueItem`）新增

| 字段 | 类型 | 含义 |
|---|---|---|
| `pending_selection` | `Option<HandoffOptions>` | 插件返回的可选项，原样保存；只在 `AwaitingSelection` 时有值 |
| `handoff` | `Option<HandoffChild>` | 子项：从哪个组、哪个条目、经由什么下载源转交来的 |

全部 `#[serde(default, skip_serializing_if = "Option::is_none")]`，旧记录照常读出。

### `HandoffChild`

| 字段 | 类型 | 含义 |
|---|---|---|
| `parent_id` | `String` | 组头队列项 id |
| `item_key` | `String` | 插件给的条目键（如 `v05`），与作品页地址一起组成档案的 `source:` |
| `label` | `String` | 显示用条目标签 |
| `source_id` | `String` | 下载源 id（如 `rapidgator`），显示「经由 …」 |
| `parts` | `Vec<HandoffPart>` | 一个或多个分卷 |
| `password` | `Option<String>` | 解压密码；不出现在任何返回给浏览器的结构里（见 api.md） |
| `fallback_sources` | `Vec<String>` | 自动选择时按优先级排在后面、也「可用」的源；当前源的镜像全部失败后依次换（FR-026） |

`HandoffPart`：`url`（当前链接）、`mirrors: Vec<String>`（备用）、`mirror_index: u32`（正在用第几个）、`size: Option<u64>`、
`done: bool`（暂存文件已完整）。单文件条目就是一个 `parts` 元素。

### 新状态

- `AwaitingSelection`：插件给了可选项、未开启自动选择。非在途、不可普通启动；经 `POST .../selection` 继续。
- `HandedOff`：组头在用户确认（或自动选择）后转成的状态，只用于显示；进度由组内子项汇总。

```text
Queued ─start─▶ Starting ─插件返回 options─┬─自动选择关─▶ AwaitingSelection ─POST selection─┐
                                          └─自动选择开──────────────────────────────────────┤
                                                                                           ▼
                                                     再次 exec_download(selection) ─▶ HandedOff（组头）
                                                                                           │ 建子项
                                                                                           ▼
子项：Queued ─▶ Starting(取地址) ─▶ Waiting/Downloading(分卷) ─▶ [解压] ─▶ 入库 ─▶ Done / Error
Starting ─插件返回 handoff────────────────────────────────────────────────────────▶ HandedOff
```

插件第一次就返回 `handoff`（不需要选择的转交，如测试插件或只有一个源的站点）时，组头直接进 `HandedOff`。

### 阶段（`lanrurugi_core::jobs`）

新增 `PHASE_RESOLVE`（「取地址」：调网盘插件拿真实地址）和 `PHASE_UNPACK`（「合并解压」）；队列行的阶段读数沿用 029 的显示。

## 组（`lanrurugi_storage::upload_folders::UploadFolder`）新增

| 字段 | 类型 | 含义 |
|---|---|---|
| `kind` | `"local"`（缺省）/ `"handoff"` | 区分本地文件夹与转交组 |
| `source_url` | `Option<String>` | 聚合站作品页 |
| `plugin` | `Option<String>` | 聚合站插件命名空间 |

`name` = 作品名，`total` = 子项数，`make_tankoubon` = 选择窗口里的勾选（自动选择时取插件设置，缺省关）。完成计数、
建单行本、`archives[index]` 都沿用现有逻辑。

## 档案来源

子项入库的档案 `source:` = `<作品页规范地址>#<item_key>`（R6）。来源登记据此判断「已有」，订阅候选用同一写法去重。

## 插件选项覆盖（`lanrurugi_storage::plugin_options`）新增

| 字段 | 类型 | 含义 |
|---|---|---|
| `handoff_source_order` | `Option<Vec<String>>` | 用户拖动后的下载源顺序；缺省用插件声明的默认顺序 |
| `handoff_auto_select` | `Option<bool>` | 是否自动选择；缺省 `false` |
| `handoff_volume_policy` | `Option<"missing" \| "all" \| "latest">` | 选卷策略；缺省 `missing` |

## 插件参数

`PluginParameter.type` 增加 `"password"`。存储不变（仍在 `customargs`）；读出给浏览器时替换为 `{"set": bool}`，活动记录里写 `"***"`。

## 解压工作目录

`<temp>/handoff/<queue item id>/`：`parts/` 放分卷（子项的暂存文件），`out/` 放解压结果。入库成功或删除子项时整个目录删除；
计入 `tempmaxsize`。现有 24 小时暂存清扫对 `Error` 状态的子项不清（等用户重试或删除，FR-020）。

## 校验规则

- `handoff` 条目：`parts` 非空，每个 `url` 是 http(s)；`item_key` 在同一次结果内唯一。
- `options`：`items` 非空；每个条目的 `sources` 键必须出现在 `options.sources` 里；卷号范围 `from ≤ to`。
- `selection` 请求：每个 `item` 必须是可选项里的条目，`source` 必须是该条目有链接的源；同一条目只能出现一次。
