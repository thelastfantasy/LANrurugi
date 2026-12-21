# API Contract: `/api/quickview`

全部仅限登录会话（`route_policy.csv`：`session` 允许；`token_admin`、`token_guest`、`guest_visitor` 拒绝）。
错误体沿用现有 `{ "operation", "error", "success": 0 }`；`code` 字段给前端翻译用。

## POST /api/quickview

请求：`{ "url": "https://…" }`

成功 200：

```json
{ "id": "QV…", "title": "…", "pagecount": 38, "plugin": "ehdl", "url": "https://…" }
```

失败：
- 400 `code=invalid_url`：不是 http(s) 地址
- 404 `code=no_plugin`：没有声明 `quick_view` 的下载插件匹配这个网址
- 422 `code=unsupported`：压缩包不是 zip、加密、或服务器不支持按段读取
- 502 `code=plugin_error`：插件报错（`error` 为插件给的原因，如画廊不存在）

## GET /api/quickview/{id}/metadata

与 `GET /api/archives/{id}/metadata` 同形状的子集：`arcid`、`title`、`tags`、`pagecount`、`progress: 0`、
`isnew: false`、`extension`、`summary: ""`，外加 `quick_view: { url, plugin, saved }`。会话不存在或不属于此登录 → 404。

## GET /api/quickview/{id}/files

```json
{ "job": 0, "pages": [ { "url": "/api/quickview/QV…/page?path=0001&optimize=1", "is_patch": false } ] }
```

## GET|HEAD /api/quickview/{id}/page

参数与 `/api/archives/{id}/page` 相同（`path`、`optimize`、`variant`、`max_short_edge`、`format`、`priority`），
响应头也相同（`x-lrr-resized`、`x-lrr-page-dimensions`、`x-lrr-preview-*` 等）。原始字节取不到 → 502（只影响该页）。概览缩略图 `thumbnail` 只给已取过的页面。

## GET /api/quickview/{id}/thumbnails?from=&count=

与 `/api/archives/{id}/thumbnails` 同形状：`{ "pages": [{ "page", "arcId", "localPage", "name" }], "total" }`。

## GET /api/quickview/{id}/thumbnail?page=N

该页已取过 → 返回它的预览变体；没取过 → 一张不缓存的灰色占位图（不为缩略图向站点取图，页面取过后概览自动换成真缩略图）。不带 `page` 时为第 1 页。

## 保存到书库

没有专门接口：阅读器用 `metadata.quick_view.{url, plugin}` 调用现有的 `POST /api/download_queue`，
`auto_fetch_metadata` 按上传页同样的规则（该网址的元数据插件是否启用）决定。

## DELETE /api/quickview/{id}

结束会话并删除缓存。200 `{ "success": 1 }`；不存在也返回 200。
