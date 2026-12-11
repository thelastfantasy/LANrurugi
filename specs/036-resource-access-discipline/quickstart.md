# Quickstart: 036 验证场景

前提：dev 容器（`mise run dev-up`）跑着本分支；Redis 可用 `podman exec lrr-dev redis-cli` 访问（DB 3 = search，DB 0 = archive）。动手制造不一致前，先 `mise run` 现有快照命令做一次备份（记忆：破坏性调试前必须备份）。

## 场景 1：NAS 式「默认搜索看不见」自动恢复（US1, SC-001）

1. 在测试库挑 3 本不属于任何单行本的档案 A、B、C；在旧版本下 `SREM LRR_TANKGROUPED A B C`，确认默认搜索（`GET /api/search?groupby_tanks=true`）找不到它们。
2. 切到本分支重启。
3. **期望**：A、B、C 立刻出现在默认搜索里；`LRR_TANKGROUPED` 不存在；日志有一条 `upgrade_036` 警告，「此前被藏起来」为 3 且列出 A、B、C；快照目录出现 `pre-upgrade-036-tankgrouped.json`；活动记录有 `library.upgrade_036`。再次重启不再出现该报告。

## 场景 2：单行本折叠与空单行本（US1 场景 3–4）

1. 建单行本 T，加入档案 A → 默认搜索 A 的标题只出现 T；`in:tank` 能搜到 A。
2. 把 A 移出 → A 立即单独出现。
3. 移出 T 的全部成员 → T 仍出现（0 页）。

## 场景 3：派生数据被破坏后，任意一次操作即纠正（US2, SC-002）

1. `SREM INDEX_<A 的某个标签> A`。
2. 通过界面改 A 的标题。
3. **期望**：`SISMEMBER INDEX_<该标签> A` 为 1；标题索引只有新标题。

## 场景 4：启动核对（US1/US4, SC-002）

1. 制造：从 `LRR_NEW` 删一个 isnew=true 的档案；往 `LRR_UNTAGGED` 加一个不存在的 id；往单行本 T 的 zset 加一个不存在且不在回收站的 id（score 99）。
2. 重启。
3. **期望**：三处均被修复；日志 `warn!` 报告含三类各 1 条；活动记录出现 `library.reconcile`；错误追踪（rustrak）出现一条对应事件。
4. 再次重启：只有一条 `info!` 摘要，无新活动、无新遥测事件。

## 场景 5：换 id 与 LANraragi 导入（US2 场景 2–3）

1. 用 033 的升级测试数据（`upgrade_033` 测试夹具）跑一次升级：新 id 出现在 `LRR_TITLES`、`LRR_NEW`，旧 id 不在任何派生集合中。
2. 导入一份含单行本的 LANraragi JSON：导入完成后不重启，默认搜索里单行本成员被正确折叠。

## 场景 6：检查拦截与棘轮（US3, SC-003）

1. 在 `crates/lanrurugi-api/src/archives.rs` 加一行 `state.redis.archive.get().await`；`mise run clippy` → 失败，输出 `[redis-conn]` 与文档链接。
2. 在任一 api 文件写 `"LANRURUGI_FOO"` 字面量并暂存；`git commit` → pre-commit 的 key-literals 失败。
3. 删掉某文件一处已登记的存量违规 → `mise run clippy` 提示缩小基线；`mise run resource-baseline` 后通过。
4. 手动把基线某个数字调大并提交 → commit-msg 钩子要求 `Resource-Baseline-Raise:` 行。

## 场景 7：性能（SC-004, SC-005）

1. 改动前后各用 `lanrurugi-server bench`（或 `scripts/` 下现有搜索基准）在 1 万本 / 300 单行本的合成库上跑 200 次默认搜索，比较中位数：增幅 ≤ 10%。
2. 10 万本合成库上重启：`/api/info` 在核对完成前即可响应；核对日志的 `elapsed` ≤ 120 s。

## 场景 8：NAS 验收（FR-019）

发版后在 NAS 上看首次启动日志：有一条核对报告，旧可见名单已移除；抽查此前看不见的那本（id 以 `caf2c1a0` 开头）在默认搜索中可见。不做任何手工修复。
