# Implementation Plan: 重任务放到子进程里跑

**Branch**: `feat/032-job-worker-process` | **Date**: 2026-12-03 | **Spec**: [spec.md](./spec.md)

## Summary

同一个可执行文件新增子命令 `lanrurugi-server job-worker`。主进程照旧在 `JobRegistry` 里建任务，然后
启动子进程；子进程自己连 Redis、建仓储，执行任务，按行输出进度和结果；主进程读这些行更新任务。
任务逻辑从"收完整 `AppState`"改成"收一个小的 `JobContext`"，主进程内与子进程内调用同一份代码。

## Technical Context

**Language**: Rust 2024；`tokio::process` 启动子进程
**Storage**: 不新增 Redis 键；子进程写的就是各任务原本写的键
**Testing**: 协议编解码、上下文与回退逻辑单测；子进程端到端在开发环境实测（内存曲线、取消、崩溃）
**Constraints**: 子进程资源上限与主进程内一致（`worker_budget`、`LoadThrottle`）；同时只跑一个同类任务的规则不变

## Constitution Check

| 原则 | 结论 |
|---|---|
| I 数据连续性 | 不改任何存储格式。✅ |
| II API 契约 | 启停接口、任务页字段不变。✅ |
| III 资源 | 正是为了资源；子进程沿用并发上限。✅ |
| VI 范围 | 只动五个批量任务，不碰入库、插件、取页。✅ |

## 设计

### 1. 任务上下文 `JobContext`（`crates/lanrurugi-api/src/job_worker/context.rs`）

```rust
pub struct JobContext {
    pub redis: RedisDbs,
    pub repos: Repositories,
    pub library: LibraryPaths,
    pub progress: Arc<dyn ProgressSink>,   // 主进程：写 JobRegistry；子进程：写 stdout
    pub cancel: CancellationToken,
}
```

- 主进程：`JobContext::in_process(&state, job_id, cancel)`。
- 子进程：`JobContext::standalone(redis_url, library paths, progress=stdout)`，路径与 Redis 地址来自与
  `serve` 相同的参数/环境变量。
- 任务核心函数改签名为 `async fn …(ctx: &JobContext, params) -> Result<Value, String>`。原来经
  `&AppState` 调用的辅助函数（`visibility::pending_ids`、`duplicates::cover::cached` /
  `hash_and_store`、`decisions::load_rejects`、`archives::stored_cover_thumbnail`、
  `thumbnail_failures::*` 等）改为收它们真正用到的东西（连接池、路径），`AppState` 版本保留为薄包装。

### 2. 子进程协议（`job_worker/protocol.rs`）

- 启动：`lanrurugi-server job-worker`，**stdin 第一行**是 JSON 任务描述 `{"kind":"…","params":{…}}`。
- 子 → 父，**stdout 每行一个 JSON**：
  `{"progress":0.42}`、`{"phase":"hash"}`、`{"heartbeat":true}`（每 10 秒）、`{"result":{…}}`、
  `{"error":"…"}`。日志走 stderr，父进程逐行转记到自己的日志。
- 父 → 子：stdin 后续行 `cancel`；**stdin 关闭（父进程没了）= 立即取消并退出**（FR-006）。
- 父进程判定：收到 `result` / `error` 后等子进程退出；子进程非零退出且没发 `result` → 失败（记退出码
  或信号）；60 秒无任何输出 → 杀掉并失败（FR-005）。

### 3. 主进程侧启动器（`job_worker/runner.rs`）

```rust
pub async fn run_job(state: &AppState, job_id: &str, kind: JobKind, params: Value,
                     cancel: CancellationToken) -> Result<Value, String>
```

- `LANRURUGI_JOB_WORKER=0` 或启动子进程失败 → 直接在本进程用 `JobContext::in_process` 跑（FR-007）。
- 否则 `Command::new(current_exe()).arg("job-worker")`，`kill_on_drop(true)`，继承环境。
- 各任务原有的启停接口只把"直接调用核心函数"换成 `run_job`。

### 4. 子进程侧（`lanrurugi-server` 的 `job-worker` 子命令）

- 不建 `AppState`、不起 HTTP、不起插件池；只连 Redis、建仓储、路径，安装同样的 mimalloc 设置。
- 读 stdin 任务描述 → 构造 `JobContext` → 调核心函数 → 输出 `result` / `error` → 退出。

### 5. 迁移顺序

1. 框架（上下文、协议、启动器、子命令）+ **坏档扫描**，端到端打通并实测；
2. BLAKE3 补算、页面指纹补算（结构与坏档扫描相同）；
3. 重复档案扫描（辅助函数最多，并补上取消）；
4. 缩略图全量重生成。

每一步都保留在主进程内跑的路径，结果一致性用同一库前后对比验证。

## Project Structure

```text
crates/lanrurugi-api/src/job_worker/{mod.rs,context.rs,protocol.rs,runner.rs}
crates/lanrurugi-api/src/{integrity_scan.rs,integrity_backfill.rs,page_identity_jobs.rs,duplicates/*,archives.rs}
crates/lanrurugi-server/src/main.rs        # job-worker 子命令
docs/architecture.md                       # 进程模型、5.10 后台任务
```
