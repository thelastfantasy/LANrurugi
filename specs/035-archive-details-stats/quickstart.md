# Quickstart: 档案/单行本详情与阅读统计

开发环境 `http://127.0.0.1:3000`，管理员密码见开发约定。

## 1. 来源

1. 上传一个 zip → `GET /api/archives/{id}/origin` 得 `kind: upload`、`filename`。
2. 用插件下载一个链接 → `kind: download`、`url`、`plugin`、`queued_at`。
3. 把一个 zip 拷进书库目录 → `kind: scan`。
4. 删除 `LANRURUGI_ORIGIN_BACKFILL_035` 后重启 → 日志打印回填结果；有队列条目的旧档案得到 `backfilled: true` 的来源，其余仍为 `null`。
5. 阅读页概览「详情」显示上述内容；单行本列出成员来源。

## 2. 阅读事件

1. 管理员读一本书几页、在某页停留 ~20 秒 → `HGETALL LANRURUGI_READSTAT:{id}` 有 `v:s:*`、`p:*`、`d:*`；`progress` 与 `LANRURUGI_READ_FREQ` 只按原有翻页变化。
2. 用只读令牌 `POST /api/archives/{id}/read-events` → 出现 `v:t:{token}`，档案 `progress` 不变。
3. 访客开关关：访客事件 204，Redis 无 `g:` 字段。开关开：出现 `g:{visitor}`；用 51 个不同编号上报 → 第 51 个记为 `g:other`。
4. `DELETE /api/stats/guests` → 所有 `g:` 字段与 `guests` 计数消失。

## 3. 统计读取

1. `GET /api/archives/{id}/stats?window=7d|30d|all`：身份、页、停留与 Redis 一致；设置时区改为 `Asia/Tokyo` 后当天数据仍落在东京日期。
2. 单行本 `GET /api/tankoubons/{id}/stats`：页码为连续页码，大小为成员之和。
3. `POST /api/stats/archives` 三本 → `total` 为三本之和。
4. `GET /api/archives/{id}/related` 返回同作者等分组。
5. `POST /api/stats/export` 的 CSV 用 Excel 打开中文不乱码；XLSX 有三张表。

## 4. 权限

只读令牌、访客对 `GET .../stats`、`.../origin`、`.../related`、`POST /stats/*`、`DELETE /stats/guests` 得 403（访客为 401/403 按现有规则）。

## 5. 界面

右键菜单与手机底部菜单「统计」、概览里的「统计」与来源分区、批量处理「统计」、设置开关与清除按钮。
