# Data Model: 档案/单行本详情与阅读统计

## ArchiveOrigin（档案 hash 字段 `origin`，JSON）

| 字段 | 类型 | 说明 |
|---|---|---|
| `kind` | `upload` \| `download` \| `subscription` \| `share_import` \| `scan` \| `split` | 入库方式 |
| `at` | u64（Unix 秒） | 入库时间 |
| `url` | string? | 下载来源链接 |
| `plugin` | string? | 下载插件命名空间 |
| `queued_at` | u64? | 加入下载队列的时间（订阅下载即匹配时间） |
| `subscription_id` | string? | 订阅 id |
| `subscription_name` | string? | 入库当时的订阅名快照 |
| `filename` | string? | 上传的原文件名 |
| `share_import_id` | string? | 分享导入 id |
| `share_label` | string? | 分享/节点的显示名快照 |
| `split_from` | string? | 拆分来源档案 id |
| `backfilled` | bool | 由回填写入（只有部分字段可信） |
| `updates` | `[{at, kind, url?}]` | 覆盖更新记录，旧在前 |

规则：入库时写一次；之后只有覆盖更新会改（追加 `updates`）；`create_or_replace` 收到 `None` 时保留已有值。

## 阅读统计（配置库）

| 键 | TTL | 内容 |
|---|---|---|
| `LANRURUGI_READSTAT:{id}` | 无 | 全部时间累计 |
| `LANRURUGI_READSTAT:{id}:{YYYY-MM-DD}` | 35 天 | 设置时区下那一天的累计 |

字段（两类键相同）：

| 字段 | 值 | 说明 |
|---|---|---|
| `v:{actor}` | 次数 | 打开（一次阅读会话） |
| `a:{actor}` | 毫秒 | 该身份累计停留 |
| `p:{page}` | 次数 | 该页被进入次数（档案本地页码，1 起） |
| `d:{page}` | 毫秒 | 该页累计停留 |
| `i:{actor}` | 1 | 身份出现过（只在全部时间键里用于访客上限） |
| `guests` | 数 | 已登记的不同访客数（只在全部时间键里） |

身份键 `actor`：`s:{family_id}`（管理员登录设备；缺 family 时 `s:unknown`）、`t:{token_id}`、`g:{visitor_id}`、`g:other`。

## 事件（请求体，不落库）

```json
{ "visitor": "a1b2c3d4e5f6g7h8", "events": [
  { "kind": "open" },
  { "kind": "page", "page": 7 },
  { "kind": "dwell", "page": 6, "ms": 12000 }
] }
```

上限：每次 ≤ 32 条；`ms` 截到 600000；`page` 必须在 1..=pagecount。

## 设置

| 字段 | 默认 | 说明 |
|---|---|---|
| `guest_read_stats` | false | 记录访客阅读统计 |

## 回填标记

`LANRURUGI_ORIGIN_BACKFILL_035`（配置库）：完成时间；存在则启动时跳过回填。
