# Research: 031

## R1 指纹存储介质

- **Decision**: 每档案一个 JSON 文件，`<thumb_dir>/fingerprints/<id 前两位>/<id>.json`，原子写（临时文件 + rename）。
- **Rationale**: 读一个档案只读它自己那份；缩略图目录本来就是"可再生缓存、按 id 分片"的地方；JSON 便于排查。千页档案约 120 KB，解析可忽略。
- **Alternatives**: Redis Hash（违反"不常驻内存"）；单个大二进制文件 / sled（引入新依赖，且全库一个文件写放大）。

## R2 失效判据

- **Decision**: 文件长度 + mtime（纳秒）。不一致整份丢弃。
- **Rationale**: 档案文件被替换/改写时两者至少一个变；读 metadata 是一次 `stat`。BLAKE3 太贵（要读全文件）。
- **Alternatives**: 记录 blake3（部分档案还没有）。

## R3 并发写

- **Decision**: 写前重读、按条目名合并已有字段、原子 rename；不加锁。
- **Rationale**: 指纹是缓存，最坏结果是一次算出的 SHA-1 被另一写入覆盖掉、下次再算；不会产生错误数据（字段都是条目内容的确定函数）。

## R4 第一层的来源

- **Decision**: zip/cbz 用 `ZipArchive::by_index_raw` 读中央目录（`name_raw` 经 `decode_archive_name` 解码，与 `list_pages` 同名），拿 `size()`/`crc32()`；其它格式走 libarchive 头部遍历，`archive_entry_size` > 0 时取字节数，无 CRC；电子书/ugoira 只记名字。
- **Rationale**: `list_pages` 同一套名字解码，保证按名查得到；拿不到的字段留空，在重定位里视为"尺寸未知 → 总是候选"，正确性不受影响。

## R5 书签原子读改写

- **Decision**: 一个通用 Lua upsert 脚本：读值（JSON → 解码；坏值 → 返回 -1），合并补丁（`cjson.null` 表示删除该键），写回。`add`/`put`/`set_name`/`set_anchor` 共用；`set_name`/`set_anchor` 带"必须已存在"标志。脚本只认新格式：旧格式在启动时已全部转换。
- **Rationale**: 跨进程原子。cjson `%.14g` 对 10 位时间戳和页字节数无损。
- **Alternatives**: `WATCH`/`MULTI`（仅作脚本被禁用时的退路，本次不实现——仓库已有三处 `Script::new` 先例，部署环境均为自带 Redis）。

## R6 重定位批量哈希

见 plan.md "Departures"。

## R7 一次性转换与备份

- **Decision**: 服务启动、接请求之前同步执行 `migrate_legacy`：读两张表，裸时间戳 → `{at,name?}`，一个 `MULTI` 里写回并删名字表。先用 `HGETALL` + `HSET` 把两张表复制到 `LANRURUGI_BOOKMARKS_BACKUP_031`、`LANRURUGI_BOOKMARK_NAMES_BACKUP_031`（不依赖 Redis 6.2 的 `COPY`），备份键已存在就不写。补页身份要读档案文件，放在启动后的后台任务 `anchor_marks_once`，完成写 `LANRURUGI_PAGE_ANCHORS_031`。
- **Rationale**: 用户要求部署时一次性替换、不留兼容分支与手动按钮。纯 Redis 的格式转换即使上万条也在毫秒级，同步做才能保证之后的代码只需认一种格式。
- **Alternatives**: 写时转换 + 手动升级按钮（首版实现，已被用户否决：新旧格式长期并存即"留坑"）。
