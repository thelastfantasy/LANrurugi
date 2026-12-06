# Data Model: 031

## 指纹文件 `<thumb_dir>/fingerprints/<ab>/<id>.json`

```json
{
  "v": 1,
  "file_len": 123456789,
  "mtime_ns": 1733401234000000000,
  "pages": [
    {"name": "0001.jpg", "size": 312457, "crc32": 3735928559, "sha1": "<40 hex>", "phash": "<16 hex> 或 a<帧数>:<16 hex>,<16 hex>,<16 hex>,<16 hex>"}
  ]
}
```

- `pages` 按 `list_pages` 的自然顺序，只含原始条目（不含补丁页）。
- `size`/`crc32`/`sha1`/`phash` 均可缺省（不写键）。
- `file_len`/`mtime_ns` 与当前文件不符 → 整份视为不存在。`v` 不符同理。

## 书签 `LANRURUGI_BOOKMARKS`（config 库，Hash）

- field：`{archive_id}:{page}`（不变）
- value（新）：`{"at":1733401234,"name":"决战前夜","anchor":{"name":"0499.jpg","size":312457,"sha1":"<40 hex>","phash":"<16 hex>"}}`
  - `name` 无则不写；`anchor` 无则不写；`anchor.size`/`anchor.sha1`/`anchor.phash` 可缺；`phash` 编码同指纹文件。
- value（旧，仅启动转换时读取）：`"1733401234"`，名字在 `LANRURUGI_BOOKMARK_NAMES` 同名 field；转换后名字表删除。
- 坏值：列表跳过；脚本返回 -1；启动转换原样保留并计数。

## 图章 `STAMPS_<page>_<ms>`（archive 库，Hash）

原有字段 `content`/`position`/`archive_id`/`icon`/`rect` 不变，新增可缺字段 `anchor`（JSON，形状同书签的 `anchor`）。

## 档案记录新增字段

- `replaced_at`（archive 库，档案 Hash 字段，Unix 秒）：这本档案最近一次覆盖旧版本的时间；`is:updated` 读它。回收站快照同名字段。

## 完成标记

- `LANRURUGI_PAGE_ANCHORS_031`（config 库，String）：启动后补页身份的任务完成一次后写入，存在即不再运行。
- `LANRURUGI_REPLACED_AT_BACKFILLED`（config 库，String）：从活动记录补 `replaced_at` 完成后写入。

## 备份键（首次转换前写入，之后不覆盖）

- `LANRURUGI_BOOKMARKS_BACKUP_031`（Hash，原样）
- `LANRURUGI_BOOKMARK_NAMES_BACKUP_031`（Hash，原样；名字表为空则不写）

## Rust 类型

```rust
// lanrurugi-core::entities（书签与图章共用）
pub struct PageIdentity { pub name: String, pub size: Option<u64>, pub sha1: Option<String>, pub phash: Option<String> }
pub struct Stamp { …, pub anchor: Option<PageIdentity> }
pub struct Bookmark { archive_id, page, bookmarked_at, name: Option<String>, anchor: Option<PageIdentity> }

// lanrurugi-api::page_relocate
pub struct PageAnchor { pub page: u32, pub name: String, pub size: Option<u64>, pub sha1: Option<[u8; 20]>, pub phash: Option<Picture> }
pub enum Picture { Still([u8; 8]), Animated { frames: u32, samples: Vec<[u8; 8]> } }
pub struct NewPage { pub name: String, pub size: Option<u64>, pub hashable: bool }
pub enum Tier { Content, Picture, Name, Page }
pub struct RelocationReport { pub moved: usize, pub dropped: usize, pub by_tier: TierCounts /* content, picture, name, page */ }
```

## 状态

书签：旧格式 →（启动转换，一次）→ 新格式无身份 →（新建时 / 启动后的补身份任务）→ 新格式有身份。图章：无身份 →（新建时 / 补身份任务 / 替换搬运）→ 有身份。
