# Contract: 资源访问检查

## 规则 id 与覆盖

| rule-id | 检查器 | 禁止 | 所属（允许 `resource-owner` 豁免） |
|---|---|---|---|
| `library-write` | clippy `disallowed-methods` | 档案/单行本仓储写方法、`lanrurugi_search::indexer` 写函数 | `lanrurugi-library`、`storage::repository`、`search::indexer` |
| `redis-conn` | clippy | 取 Redis 连接（`Pool::get`）、`redis::cmd`、`redis::pipe` | `lanrurugi-storage`、`lanrurugi-search`、`lanrurugi-library` |
| `fs-write` | clippy | `std::fs`/`tokio::fs` 的写、删、改名、建目录、复制；`File::create` | `storage::fsutil`、`scanner`、owners 登记的缓存模块 |
| `subprocess` | clippy | `std::process::Command::new`、`tokio::process::Command::new` | `lanrurugi-plugin`、`lanrurugi-book`、`api::job_worker`、`*-ipc` |
| `http-client` | clippy | `reqwest::Client::{new, builder}`、`ClientBuilder::build` | `lanrurugi-egress`、`lanrurugi-llm` |
| `plugin-pool` | clippy | `PluginPool` 的调用方法 | `api::plugins` |
| `key-literal` | `key-literals.py` | 字面量 `"LRR_…"`/`"LANRURUGI_…"`/`"TANK_…"`/`"INDEX_…"`（含 `format!` 模板） | `storage/src/keys.rs`、`search/src/keys.rs`、owners 登记模块；`#[cfg(test)]`、`tests/` 不计 |

测试代码不计：`tests/`、`examples/`、`benches/` 下的文件，以及文件中第一个 `#[cfg(test)]` 之后的诊断。

`clippy.toml` 中每项的 `reason` 以 `[rule-id]` 开头，`ratchet.py` 据此归类。

## 命令

| 命令 | 行为 |
|---|---|
| `mise run clippy` | `cargo clippy --workspace --all-targets --message-format=json` → `ratchet.py check`。任何非 `disallowed_*` 警告/错误 → 失败（与原 `-D warnings` 等价）；`disallowed_*` 按文件×规则与基线比较 |
| `python3 scripts/resource-access/key-literals.py [files…]` | 无参数扫全仓；pre-commit 传暂存文件 |
| `mise run resource-baseline` | 重算基线并写回；**拒绝**任何数字变大（需手改并在提交消息加 `Resource-Baseline-Raise: <理由>`） |

## 输出格式（失败时）

```text
crates/lanrurugi-api/src/foo.rs:120:17 [redis-conn] 业务代码直接取 Redis 连接
  → 改用所属模块的方法；规则说明见 docs/dev/resource-access.md#redis-conn
基线：crates/lanrurugi-api/src/foo.rs redis-conn 3 → 实测 4（新增 1）
```

低于基线时：

```text
crates/lanrurugi-api/src/archives.rs redis-conn 基线 23，实测 21 —— 运行 mise run resource-baseline 缩小基线
```

## 豁免标注

- 所属模块：模块顶部 `#![expect(clippy::disallowed_methods, reason = "resource-owner: <rule-id>[, <rule-id>]")]`，且路径登记在 `owners.toml`。
- 单点例外（跨模块但确属合理）：该行上方 `#[expect(clippy::disallowed_methods, reason = "resource-exception: <rule-id>: <一句理由>")]`；`ratchet.py` 把它计入该文件该规则的基线数（例外也只减不增），评审清单要求逐条看理由。

## 提交消息

基线文件中任何数字相对 `git merge-base HEAD origin/dev` 变大，commit-msg 钩子要求消息体含 `Resource-Baseline-Raise: <理由>`；CI 同样检查。
