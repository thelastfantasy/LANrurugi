# Tasks: 032 重任务放到子进程里跑

## Phase 1: 框架 + 坏档扫描（US1、US2）

- [x] T001 `JobContext`（Redis、仓储、目录）；进度回报改为回调（主进程写 JobRegistry，子进程写 stdout）
- [x] T002 子进程协议：任务描述、进度/阶段/通知/心跳/结果/错误行、取消行、stdin 关闭即退出；单测
- [x] T003 启动器 `run_job`：启动子进程、转记 stderr 日志（按子进程的级别）、超时与异常退出判定、取消转发、回退到进程内
- [x] T004 `lanrurugi-server job-worker` 子命令：不建 AppState，只连 Redis、仓储、路径
- [x] T005 坏档扫描改收 `JobContext`，启停接口改用 `run_job`
- [x] T006 开发环境实测：主进程内存曲线、子进程出现与退出、取消、关闭输入后子进程自退、结果一致

## Phase 2: 补算任务

- [x] T010 BLAKE3 补算改用 `JobContext` + `run_job`
- [x] T011 页面指纹补算改用 `JobContext` + `run_job`

## Phase 3: 重复档案扫描（US1、US2）

- [x] T020 辅助函数去 `AppState` 依赖：隐藏中档案、封面哈希读写、已有判定、分组写入、封面缩略图读取、语义复核
- [x] T021 `run_scan` 改收 `JobContext`，补上取消（`DELETE /database/duplicates/scan`、页面「停止」按钮）；启停接口改用 `run_job`
- [x] T022 实测：前后两次扫描分组一致；主进程内存曲线

## Phase 4: 缩略图全量重生成

- [x] T030 `spawn_regen_thumbnails_job` 改用 `JobContext` + `run_job`
- [x] T031 实测：主进程内存增长 ≤ 50 MB（SC-001）

## Phase 5: 收尾

- [x] T040 `LANRURUGI_JOB_WORKER=0` 回退验证（US3）
- [x] T041 `docs/architecture.md`（进程模型、5.10、第 6 节）、CLAUDE.md 状态块
- [ ] T042 NAS（beta 发布后）实测：扫描期间与之后主进程常驻内存

## Implementation Record（2026-12-03）

### 实际做法与 plan.md 的出入

1. **没有 `ProgressSink` 对象**：进度走回调。`run_job(state, kind, params, cancel, on_event, in_process)`
   把子进程发来的 `Progress` / `Fraction` / `Phase` / `Notice` 交给 `on_event`；单一进度的任务用
   `job_worker::on_progress` 适配。`JobContext` 只有 `redis`、`repos`、`library`，取消信号单独传。
2. **单文件**：`crates/lanrurugi-api/src/job_worker.rs`，没拆成 `job_worker/{context,protocol,runner}.rs`。
3. **重复扫描的页面状态**（阶段、分组修订号、页面推送）原本是主进程里的静态变量。子进程改为发
   `Phase` 和 `Notice("groups" | "changed")`，主进程的 `duplicates::scan_event` 再更新这些状态；
   `store_groups` 不再自己加修订号。
4. **恢复闸门**由主进程看守（每秒查一次，开始前也查），关上时向子进程发取消，任务以恢复的提示失败。
5. **用户停止重复扫描**：已发布的部分分组保留，扫描标记写成"已达重试上限"，页面显示"上次扫描被打断"，
   但下次启动不会自动重跑。
6. **缩略图重生成**改为每 128 个档案一批渲染，进度逐批前进；子进程自己读档案列表和缩略图设置，
   调用方不再传入。
7. `scripts/dev-container-run.sh` 透传 `LANRURUGI_JOB_WORKER`，便于开发环境验证回退。
8. **顺带修的老问题**：重复扫描的封面特征缓存（`LANRURUGI_DUP_COVER_HASH`）只按档案 ID 存、从不作废，缩略图
   重生成、「设为封面」、档案被覆盖后一直用旧封面的特征（开发环境实测重生成后 118 个变了，3 个是换了封面）。
   现在每条记录带封面文件的大小和修改时间（`v2:<哈希>:<长度>-<mtime>`），对不上就重算；旧 `v1:` 记录全部
   作废，第一次扫描会把封面重算一遍。
9. 手机上（≤ 640px）重复档案页的按钮去掉旧主题的 150px 最小宽度，按文字宽度显示并可换行（用户已确认）。

### 已验证（开发环境，414 个档案）

| 项 | 结果 |
|---|---|
| 坏档扫描 | 子进程约 56 MB，主进程不涨；结果与改前相同（414 检查 / 2 损坏）；停止后子进程退出 |
| BLAKE3 补算 | 走子进程；本库已全部算过（0 个待补） |
| 指纹补算 | 子进程约 54 MB，主进程 1070→1071 MB；414 个，2 个失败（即那两个损坏档） |
| 重复扫描 | 两次完整扫描分组相同（8 组，键集合校验和一致）；清空封面哈希缓存后中途停止：0.04 秒内任务标为已取消，子进程退出，页面显示"被打断"；重扫后恢复 |
| 缩略图全量重生成（force） | 子进程峰值 441 MB，主进程全程 1075 MB 不变；414 个，3 个坏档失败并记入失败表 |
| 输入关闭（模拟主进程死亡） | 子进程 9 毫秒内退出，并先发出"已停止"错误行 |
| `LANRURUGI_JOB_WORKER=0` | 重复扫描、坏档扫描都在主进程里跑（全程 0 个子进程），结果相同 |
| 封面缓存作废 | 旧格式全部重算（32 秒，411 个）；再扫全部命中（0.6 秒）；改动一个封面文件后只那一条按新时间重算 |

### 未验证

- 子进程启动失败时的自动回退（代码路径与 `=0` 相同，只是触发条件不同）。
- 子进程崩溃 / 60 秒无输出被杀（没有制造崩溃）。
- 原生包里启动子进程（同一可执行文件，`current_exe()`）。
- NAS 上的内存曲线（T042）。
- `lanrurugi-api` 的完整单元测试没跑（只跑了 `check-crate`）；新增的协议与日志解析单测随 CI 跑。
