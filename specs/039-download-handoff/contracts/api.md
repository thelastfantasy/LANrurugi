# Contract: HTTP 接口

全部挂在 `/api` 下。会话、Admin 令牌可用的范围沿用现有下载队列接口；新增的「测试登录」只对登录会话开放。
写进 `docs/api/sidecar/handoff.yaml`，由 011 的文档生成器合并。

## 队列项的新形状（`GET /download_queue`、队列推送流）

```jsonc
{
  "id": "…",
  "state": "awaiting_selection" | "handed_off" | …现有状态,
  "upload_folder": { "id": "…", "index": 0 },          // 组头与子项都有
  "selection_summary": { "title": "超人X", "items": 19 }, // 只在 awaiting_selection 时；完整可选项走下面的接口
  "handoff": {                                          // 只在子项上
    "parent_id": "…",
    "item_key": "v05",
    "label": "第 5 卷",
    "source_id": "rapidgator",
    "parts": [{ "done": true, "size": 123 }, { "done": false }],
    "has_password": true                                // 密码本身不返回
  }
}
```

`GET /upload-folders` 的组记录多出 `kind`、`source_url`、`plugin`。

## `GET /download_queue/{id}/selection`

只在 `awaiting_selection` 时可用，否则 409。

```jsonc
{
  "title": "超人X",
  "url": "https://ww1.dlraw.tv/…/",
  "plugin": "download/dlraw",
  "sources": [
    { "id": "rapidgator", "name": "rapidgator", "status": "ready", "plugin": "download/rapidgator" },
    { "id": "katfile", "name": "katfile", "status": "no_plugin" },
    { "id": "turbobit", "name": "turbobit", "status": "needs_account", "plugin": "download/turbobit", "login_plugin": "login/turbobit" }
  ],                                   // 已按用户设置的优先级排序
  "items": [
    {
      "key": "v05", "label": "Chojin_X_v05", "volumes": { "from": 5, "to": 5 },
      "variant": false, "owned": true,
      "sources": { "rapidgator": { "parts": 1, "size": 52428800 } },
      "suggested": "rapidgator"        // 按优先级预填的源；owned 或 variant 的条目为 null（默认不勾）
    }
  ],
  "auto_select": false,
  "volume_policy": "missing",
  "make_tankoubon": false
}
```

## `POST /download_queue/{id}/selection`

```json
{ "choices": [{ "item": "v09A", "source": "rapidgator" }], "make_tankoubon": true }
```

- 200：`{ "group": "<upload folder id>", "children": ["<queue id>", …] }`，组头变 `handed_off`，子项进入队列（按现有并发规则启动）。
- 400 `invalid_choice`：条目或源不在可选项里、同一条目重复、`choices` 为空。
- 409：不在 `awaiting_selection`。
- 502 `plugin_error`：第二次插件调用失败，组头回到 `awaiting_selection` 并带错误，用户可重试。

## `POST /plugins/test-login?namespace=<login plugin>`

用已保存的设置调 `testLogin`。

- 200：插件返回的 `TestLoginResult`。
- 404：没有这个插件或它没有声明 `test_login`。
- 502：插件调用失败（超时、异常），`{ "error": "…" }`。

`route_policy.csv`：`token_admin`、`token_guest`、`guest_visitor` 对 `/api/plugins/test-login` deny。

## `GET /plugins/settings` / `PUT /plugins/settings`

`password` 类型参数：GET 返回 `{"set": true}` 或 `{"set": false}`；PUT 收到 `{"set": true}` 保留原值，收到字符串则替换，空字符串清除。

## `GET /plugins/options` / `PUT /plugins/options`

返回 / 接受新增的 `handoff_source_order`、`handoff_auto_select`、`handoff_volume_policy`（见 data-model）。插件声明了
`handoff` 时 GET 附带 `handoff_sources: [{id, name, status}]`（状态算法与选择窗口相同）供设置页显示。

## 新错误种类（`QueueError.kind`）

| kind | 字段 | 含义 / 设置链接 |
|---|---|---|
| `no_plugin_for_url` | `url` | 没有能处理该网址的下载插件 |
| `handoff_too_deep` | `plugin` | 只允许转交一次 |
| `handoff_item_gone` | `item` | 确认选择时站点上已没有这个条目 |
| `archive_password_required` | — | 需要解压密码 |
| `archive_password_wrong` | — | 解压密码错误 |
| `unpack_failed` | `detail` | 解压失败（格式不认识、文件损坏） |
| `unpack_no_images` | — | 解压后没有图片 |
| `unpack_no_space` | `needed`, `available` | 临时空间不足 |
| `unpack_tool_missing` | — | 本机没有 7-Zip（`LANRURUGI_7ZZ`）|

插件错误（`plugin_error`）的 `settings` 链接指向**子项自己的**插件或其登录插件（FR-006），这是现有行为，子项的
`plugin_namespace` 就是网盘插件。
