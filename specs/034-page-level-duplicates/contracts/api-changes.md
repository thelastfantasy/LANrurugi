# API changes (034)

## `POST /api/database/duplicates/scan`

新增可选查询参数 `mode`：`cover`（默认，与现在一致）或 `deep`。其它取值 400。`threshold` 不变（0–7，只作用于封面比对）。

## `GET /api/database/duplicates/groups`、`/groups/{key}`

组上追加 `containment: boolean`；`pairs[]` 每项追加 `method`、`pages_matched?`、`coverage_a?`、`coverage_b?`、`contains?`（见 data-model.md）。

## `GET /api/database/duplicates/events`

`phase` 可能取到 `fingerprints`、`verify`；`done`/`total` 在这两个阶段分别是「已准备指纹的档案 / 需要准备的档案」与「已核验的对 / 候选对」。
