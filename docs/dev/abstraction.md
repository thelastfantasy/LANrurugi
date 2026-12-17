# 抽象与复用

- 同一流程只要有可能被第二处使用，就抽成一个抽象，并让所有调用方走它。不要在主流程旁边再写一份"差不多"的实现。
- 发现已有抽象能服务新场景时，**扩展抽象点**并让调用方直接使用，而不是复制它的逻辑或绕开它。改抽象时把受影响的调用方一并迁移。
- **档案 / 单行本相关的读写（含 metadata 及其它由 API 发起的写操作）必须留下活动记录**，并在统计面板的时间线里看得到。活动写入是抽象实现自身的一部分（例如替换/成员替换抽象里完成记录），不能依赖每个调用点自觉补一行 `record_manual`。
  - 抽象返回/写入活动时带上足够的面板展示信息：目标 id/name/kind、before/after 关键计数或标题，以及触发的 reason。
  - 新增一条写路径或新抽象时，先确认它写出的 activity 能在对应统计面板的 `UpdateHistory` 过滤器里出现；漏记视为功能未完成。
  - **一次 API 请求就是一个活动单位**：同一个请求改动同一目标的多个字段（标签、标题、成员、章节名）只记一条活动，payload 带上完整 before/after；不要为内部步骤再各写一条 `member_add`/`metadata_update`。需要批量创建带成员的单行本时，创建接口一次收齐成员，不在前端创建后再补一次成员更新；只有独立的成员增删接口才记单成员事件。
- 文档随实现更新：流程/数据结构变更同提交更新 `docs/architecture.md`；本规则适用于此后所有功能开发。
- 重复图像 / 档案检测的共享底层只有两处，新功能不得再自建副本：
  - **页面视觉指纹与距离**：`lanrurugi_scanner::picture::Picture`（encode/decode、`distance`、`visual_distance`、`informative_hashes`）是唯一的页面图像身份类型；hash 计算走 `lanrurugi_imgcompare::alignment::{hash_page, hash_page_normalized, hash_bits}`。`lanrurugi_anchoring` 重导出 `Picture` 供换版定位/重复页 API 使用，`duplicates::deep`、`duplicates::cover`、`duplicates::detect`、`page_duplicates` 都经它比较/编码/取样，不要再写 `Pic` 之类的局部镜像类型或第二套距离公式。
  - **页序列对齐**：`lanrurugi_imgcompare::alignment` 统一拥有阈值常量（`MAX_HAMMING_DISTANCE`、`DISTINCT_MAX_DISTANCE`、`DISTINCT_MARGIN`）与 `distinct_matches`；手动质量比较走带 band+rescue 的 `align_with_rescue`，全库深扫走全长矩阵的 `align_max_matches`。band 半径必须覆盖 `|n-m|`，保证页数不同的两个序列的终点可达；改对齐规则时同时验证两处调用方与测试。
- 版本链的补齐只有一处实现：`version_chains::merge_reported_history`（合并缺失 source 并写 `LANRURUGI_ARCHIVE_VERSION_HISTORY_<id>`）。批量「检查版本链」任务与阅读页触发的 `check_updates { with_history: true }` 都必须走它，不要在更新检查或其它入口再写一份合并/存储逻辑；更新组件只依据真正存下的版本链（>1 版）显示，不能仅凭插件 `has_other_revisions` 显示一个空历史弹窗。
