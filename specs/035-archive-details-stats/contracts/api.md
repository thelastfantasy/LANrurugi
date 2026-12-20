# API Contract: 档案/单行本详情与阅读统计

所有路径以 `/api` 开头。「管理员」= session 与 admin 令牌；`token_guest`、`guest_visitor` 拒绝。

## 写入

### `POST /archives/{id}/read-events`
- 身份：session、admin 令牌、只读令牌、访客（`guest_read_stats` 开时；关时 204 并丢弃）。
- Body：见 data-model「事件」。
- 204：已记录或已丢弃；400：格式错；404：档案不存在或访客不可见。
- 不改 `progress`、`lastreadtime`、`LRR_TOTALPAGESTAT`、`LANRURUGI_READ_DAILY:*`、`LANRURUGI_READ_FREQ`。

## 读取（管理员）

### `GET /archives/{id}/origin`
`{ "origin": ArchiveOrigin | null }`

### `GET /tankoubons/{id}/origins`
`{ "members": [{ "id", "title", "origin": ArchiveOrigin | null }] }`

### `GET /archives/{id}/stats?window=7d|30d|all`
```json
{
  "id": "...", "kind": "archive", "window": "30d",
  "title": "...", "size": 123, "pagecount": 57, "chapters": 4,
  "views": 12, "dwell_ms": 340000,
  "identities": [{ "key": "s:abc", "kind": "session|token|guest|guest_other",
                   "label": "...", "status": "active|revoked|gone", "views": 3, "dwell_ms": 1000 }],
  "pages": [{ "page": 7, "views": 4, "dwell_ms": 120000 }]
}
```

### `GET /tankoubons/{id}/stats?window=`
同上，`kind: "tankoubon"`；`pages` 为连续页码；另含 `members: [{id, title, size, pagecount, page_offset}]`。

### `POST /stats/archives`
Body `{ "ids": [...], "window": "30d" }`（档案与单行本 id 混合，≤ 2000）。
```json
{ "window": "30d",
  "total": { "count": 3, "views": 40, "dwell_ms": 9000, "size": 1, "pagecount": 1, "chapters": 1,
             "by_kind": { "session": 30, "token": 6, "guest": 4 } },
  "items": [{ "id", "kind", "title", "views", "dwell_ms", "size", "pagecount", "chapters", "by_kind" }] }
```

### `GET /archives/{id}/related`（2026-12-20 已移除：只是作者标签链接加标题列表，标签搜索已能做到）
`{ "groups": [{ "kind": "artist|group|cosplayer|tankoubon", "value": "...", "query": "...", "total": 30,
               "archives": [{ "id", "title" }] }] }`

### `POST /stats/export`
Body `{ "ids": [...], "window": "30d", "format": "csv|xlsx", "labels": { ...表头与类别文字 } }`
返回文件（`Content-Disposition: attachment`）。CSV 为 UTF-8 带 BOM。

### `DELETE /stats/guests`
清除所有档案统计里的访客数据。`{ "archives": 12 }`（受影响档案数）。

## 设置
`guest_read_stats`（bool）进现有设置读写接口。
