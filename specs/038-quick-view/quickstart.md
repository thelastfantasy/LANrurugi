# Quickstart: 快速查看验证

真实地址只从环境变量或本地书库的 `source:` 标签取，不写进仓库。

## 前提

- dev 容器运行中，已登录。
- `TEST_REAL_EHENTAI_GALLERY_URL`（公开画廊）、`TEST_REAL_CHAIKA_ARCHIVE_URL`（chaika 档案页，zip）设置在 `.env.local`；
  没设时可从开发库任一档案的 `source:` 标签挑一个。

## 场景 1：E-Hentai（US1）

1. 上传页「快速查看」框粘贴画廊地址，点「快速查看」。
2. 期望：阅读器打开，标题和总页数正确，第一页 ≤ 5 s 出现；翻页流畅；跳到最后一页几秒内出现。
3. `curl -s localhost:3000/api/search?filter=<标题关键字>` 搜不到；活动记录无新增。

## 场景 2：保存到书库（US2）

1. 快速查看中点「保存到书库」。
2. 期望：上传页下载队列出现该地址；再次点击提示已加入，不重复。

## 场景 3：chaika（US3）

1. 粘贴 chaika 档案地址，点「快速查看」。
2. 期望：首页 ≤ 10 s；服务端日志里该会话的按段请求总字节数 < 压缩包 10 %；跳到第 50 页只多一两次按段请求。
3. 页面顺序与该档案正式下载入库后的 `/api/archives/{id}/files` 一致。

## 场景 4：保护（US4）

1. 连续快速翻页，日志中同一图片主机的并发取图 ≤ 3。
2. 把闲置时间临时调小（测试构建常量）或等待 2 h，确认 `<temp>/quickview/<id>/` 被删除。

## 场景 5：拒绝

- 访客：`curl -X POST localhost:3000/api/quickview -d '{"url":"…"}'`（无登录）→ 401/403。
- 未支持的网址 → 404 `no_plugin`；rar 档案 → 422 `unsupported`。
