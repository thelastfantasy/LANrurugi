# Data Model: 页级重复检测

只追加字段，不改已有字段，不新增 Redis 键。

## PairEvidence（`duplicates/model.rs`，存于 `LANRURUGI_DUP_GROUPS` 的组记录里）

| 字段 | 类型 | 说明 |
|---|---|---|
| `method` | `"cover"` \| `"pages"` | 新增，默认 `cover`（旧记录读出来就是封面证据） |
| `pages_matched` | `u32?` | 页级：对上的页数 |
| `coverage_a` / `coverage_b` | `f64?` | 页级：对上的页数 ÷ 该边页数 |
| `contains` | `string?` | 包含关系：包含方的档案 ID（另一方被它包含） |

封面证据的 `distance`/`similarity` 对页级证据填 `cover` 距离（两边都有封面哈希时）或 64/0（没有时）。

## GroupRecord

| 字段 | 类型 | 说明 |
|---|---|---|
| `containment` | `bool` | 新增，默认 `false`；包含关系组 |
| `algorithm` | `string` | 纯封面组仍是 `cover-phash-v1`；含页级证据的组是 `pages-v1` |

## 组视图（`GET /database/duplicates/groups`）

`pairs[]` 透传上面的追加字段；组上追加 `containment`。

## 扫描状态

`phase` 追加 `fingerprints`、`verify` 两个值。

## 决定（`LANRURUGI_DUP_DECISIONS`）

形状不变。清理时新组从过期记录继承同一档案 ID 的决定（取 `updated_at` 最新的那条）。

## 页指纹（031，`<thumb_dir>/fingerprints/<ab>/<id>.json`）

形状不变。本特性写入 `phash`（`Picture::encode`：静图是 16 位十六进制）。
