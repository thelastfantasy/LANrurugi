# 外部资源访问规范

宪章 Principle VIII 的实施说明（spec 036）。一句话：**每类外部资源只有一个所属模块，别处只调用它提供的业务方法**——像 ORM 不让业务代码自己拼 SQL 那样。

## 为什么

绕过所属模块，就绕过了它保证的东西：记录锁、派生数据、活动记录。「合并单行本时是否单独显示」原来是一份名单，由十来处代码各自增删；某一处把 64 本档案错移出去后，默认搜索再也搜不到它们，而且已经查不出是哪一处干的。所属模块唯一，才能让这种写入点没法悄悄加进来。

## 资源、所属模块与规则

| 规则 id | 资源 | 所属模块（可以直接访问） | 其他地方应该 |
|---|---|---|---|
| `library-write` | 档案、单行本记录与其派生数据 | `lanrurugi-library`、`storage::repository`、`search::indexer` | 调 `state.lifecycle` 的方法，见 [library-lifecycle.md](library-lifecycle.md) |
| `redis-conn` | Redis 连接与命令 | `lanrurugi-storage`、`lanrurugi-search`、`lanrurugi-library` | 用对应仓储 / 模块的方法；缺方法就在所属模块里加 |
| `fs-write` | 书库目录与缓存目录里的写、删、改名、建目录 | `storage::fsutil`、`lanrurugi-scanner`、`lanrurugi-plugin`、各缓存模块（如 `lanrurugi-book` 的渲染缓存） | 经 `fsutil::in_dir` 或所属缓存模块 |
| `subprocess` | 子进程 | `lanrurugi-plugin`、`lanrurugi-book`、各 `*-ipc`、`api::job_worker` | 调这些模块的客户端 |
| `http-client` | 对外 HTTP | `lanrurugi-egress`、`lanrurugi-llm` | 用 egress 提供的客户端（遵守代理与出站策略） |
| `plugin-pool` | 插件运行时 | `api::plugins` | 调 `plugins.rs` 的业务函数 |
| `key-literal` | Redis 键名字面量 | `storage/src/keys.rs`、`search/src/keys.rs`、所属模块 | 用 `keys` 里的常量或函数 |

## 检查怎么工作

- `clippy.toml` 的 `disallowed-methods` 列出每条规则禁止的方法，`reason` 以 `[规则 id]` 开头。
- `mise run clippy`（以及提交前检查与 CI）把 clippy 的输出交给 `scripts/resource-access/ratchet.py`：
  - 其他任何警告照旧失败（等于原来的 `-D warnings`）；
  - `disallowed_*` 按「文件 × 规则」计数，与 `scripts/resource-access/baseline.toml` 比：**超出就失败**；**少了也失败**，提示运行 `mise run resource-baseline` 把基线降下来——修掉的空位不能留给别人再用。
- Redis 键名字面量由 `scripts/resource-access/key-literals.py` 检查（clippy 看不到字符串内容），提交前只查暂存的文件，CI 查全仓，同样计入基线。
- 测试代码不计：`tests/`、`examples/`、`benches/` 下的文件，以及 `#[cfg(test)] mod … { … }` 块（按大括号配对，跳过注释、字符串和 raw string）。块的结尾 `}` 必须单独一行、与属性同样缩进，否则检查失败——宁可报错，也不让范围算错而把正式代码当成测试豁免掉。

## 豁免的写法

- **所属模块**：模块顶部 `#![allow(clippy::disallowed_methods, reason = "resource-owner: <规则 id>")]`（用 allow 而不是 expect：有的所属模块只在测试里调用被禁止的方法，正式构建时 expect 会落空），并在 `scripts/resource-access/owners.toml` 登记这个文件和它拥有的规则。没登记的豁免、或登记的模块用了不属于它的规则，检查失败。clippy 带 `--force-warn` 运行，所以 allow 底下的调用照样报出来，由脚本按规则判断：只有调用所在文件属于某个所属模块的范围（`lib.rs` 是整个 crate，不含旁边的 `main.rs` 和 `bin/`；普通模块文件是它自己和同名子目录），**并且**这次调用的规则正是该模块登记的规则，才不计数。比如 `lanrurugi-search` 只拥有 `redis-conn`，它要是调了 `ArchiveRepository::update`（`library-write`），照样计入。
- **确有理由的单点例外**：在那一行上方写 `#[expect(clippy::disallowed_methods, reason = "resource-exception: <规则 id>: <一句理由>")]`。例外照样计入该文件的基线，评审时逐条看理由。

## 基线只减不增

- 新代码不该让任何数字变大。真要调大（例如把一段旧代码整体搬到新文件），手改 `baseline.toml`，并在提交消息里写一行 `Resource-Baseline-Raise: <理由>`，否则 commit-msg 钩子和 CI 拒绝。
- 修掉存量后运行 `mise run resource-baseline`，它只会把数字调小。
- 提交消息这一行由两处检查：本地 commit-msg 钩子（`raise-check.py`），以及 CI 的 `resource-baseline-raise` 任务（`raise-check.py --range`，逐个检查这次推送或 PR 里改了基线的提交，跳过合并提交）。
- 调大只是记账，不是放行：记进去的就是要还的债。2026-12-11 按规则判断所属模块后查出 29 处原有调用（832 处，见 036 的 `tasks.md`），其中 `crates/lanrurugi-api/src/plugins.rs` 占 17 处（直连 Redis 8、直接写插件文件 9），最该先还。

## 所属模块内部的写法

- 整库列键用 `SCAN`（如 `lanrurugi_search::grouping::scan_keys`，每步 1000），不用 `KEYS`：`KEYS` 在遍历期间独占 Redis，10 万本时一次约 40 ms，其间所有请求都在等。
- 代价是 `SCAN` 不是快照：遍历期间新增或删除的键可能出现也可能不出现。搜索要的是「当时大致的全集」，下一次搜索就对；需要一致结果的地方（核对、升级、备份）不能拿它当依据，要么在记录锁下重读，要么另想办法。
- 发给 Redis 的批量命令每 1000 条一个 pipeline（`list_all`、`hmget_many`、`TankView::load` 都这样），整库塞进一个 pipeline 会让回复超过客户端的响应超时。

## 评审清单

- [ ] 新增或改动的代码里有没有直接取 Redis 连接、拼 Redis 键名、写书库/缓存文件、起子进程、新建 HTTP 客户端、直调插件池？有的话是否放在所属模块里。
- [ ] 改动档案或单行本的地方是否经 `state.lifecycle`（见 [library-lifecycle.md](library-lifecycle.md)）。
- [ ] 新增的 `resource-exception` 是否写了站得住的理由。
- [ ] `baseline.toml` 只变小；变大时提交消息里有 `Resource-Baseline-Raise:`。
- [ ] 新的资源类别或新的所属模块：`clippy.toml`、`owners.toml` 与本文件同步更新。
