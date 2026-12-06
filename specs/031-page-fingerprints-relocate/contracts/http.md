# HTTP contracts: 031

端点照 `POST/DELETE /database/blake3-backfill`（027）的形状：同时只跑一个，重复点击返回已在跑的那个。书签格式转换与补页身份没有端点：启动时自动执行（作业控制台里的 `page_anchors` 任务，结果 `{"bookmarks","stamps","anchored","skipped"}`）。

## `POST /database/fingerprint-backfill`

`{"operation": "fingerprint_backfill", "success": 1, "job": "<job id>", "already_running": true?}`

## `DELETE /database/fingerprint-backfill`

`{"operation": "fingerprint_backfill_stop", "success": 1, "stopped": bool}`

作业结果：`{"archives": N, "filled": N, "failed": N, "cancelled": bool}`

## 替换记录（活动日志里 "replaced" 条目的每个 retired 元素）新增可选字段

```json
"carryover": {"moved": 3, "dropped": 1, "by_tier": {"content": 2, "picture": 0, "name": 1, "page": 0}}
```

权限：`token_guest` 拒绝（与 blake3-backfill 一致）；`guest_visitor` 由既有 `/api/database/*` 规则覆盖。
