# Quickstart: 031

## 1 单元测试（无需 Redis）

`mise run test-crate -- lanrurugi-api page_relocate` 与 `mise run test-crate -- lanrurugi-scanner fingerprints`：覆盖 #435 验收 1–10、13、15–17 的纯函数部分与指纹文件的失效/合并。

## 2 Redis 集成（需 `LANRURUGI_TEST_REDIS_URL`）

- `bookmarks` 测试：启动转换（名字并入、名字表删除、备份只写一次、幂等）、`set_name` 目标不存在返回 0、记录字段在多次写入间保留。
- `revision_carryover` 端到端：插页 + 同名异图、改名、重编码、重复空白页、页数变化各一组。

## 3 真实部署

1. 在 dev 容器里找一本带书签的档案，`redis-cli -n <config db> HGET LANRURUGI_BOOKMARKS <id>:<page>`：新建的书签应为带 `anchor` 的 JSON。
2. rebuild 后启动：日志有 "bookmarks converted to the 031 record format"；`EXISTS LANRURUGI_BOOKMARK_NAMES` 为 0，`EXISTS LANRURUGI_BOOKMARKS_BACKUP_031` 为 1；作业控制台出现 `page_anchors` 并完成，之后书签值与图章哈希都带 `anchor`，`EXISTS LANRURUGI_PAGE_ANCHORS_031` 为 1；再重启不再出现该任务。
3. 设置页点「补算页面指纹」→ `<thumb_dir>/fingerprints/` 下出现分片文件；停止后再点会从未完成处继续。
4. 用订阅/上传触发一次 `always_overwrite` 替换（新版本前面插几页），书签落在原图上；活动日志的替换记录里有 `carryover`。
5. 回退演练：按 spec.md "回退步骤" 恢复备份键，旧版本能看到升级前的书签。
