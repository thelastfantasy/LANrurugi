# 发布新版本

`dev` 是日常开发分支，`main` 是发布分支。发布就是把 `dev` 合进 `main`，再在 `main` 上打 tag。

发布期间状态会一直变：`dev` 会进新的 PR（包括 Dependabot 自己开的）、CI 会重跑、`main` 会前进。**每一步开始前都要重新确认当前状态，不能只在最开始查一次。**

## 三条硬规则

1. **冻结**：从第 3 步（改版本号）开始，`dev` 不再进任何新提交。发布期间出现任何该进这次版本的 PR——功能、修复、Dependabot 都算——先按第 2 步合进 `dev`、等 CI 绿，再继续原来的步骤。
2. **Dependabot 要查三次**：改版本号前、建 `dev` → `main` 的 PR 前、打 tag 前，各查一次。它是定时任务，会在发布过程中自己开 PR；"一开始查过"不代表后面没有。
3. **tag 是最后一步**：打 tag 之前，open PR 里不能有该合未合的，`main` 必须已经包含这次发布的全部内容。

## 步骤

### 1. 冻结 `dev`

这次要发布的功能 PR 都合进 `dev`，并等 `dev` 的 CI 绿：

```sh
gh run list --branch dev --limit 3
```

然后核对线上文档会说的内容。文档站、API 参考、SDK 参考和首页只在推送到 `main` 时重新构建发布，平时改了代码、
没跟着改文档，要到发版后才会在线上露出来：

```sh
mise run release-precheck      # 先重新生成 API 参考（docs-api），再运行 scripts/release/precheck.py
```

它检查四件事，前三件有问题时以失败退出：

1. **环境变量**：文档站、首页、README、`compose*.yaml`、`.env.example` 里写到、但代码已经不再读取的变量
   （改名或删除后没跟着改的）。
2. **首页的 compose 文本**（`homepage/src/copy.mjs` 中英日三份）与文档站安装页（`guide/install.mdx` 的 beta 段）
   的挂载路径和环境变量是否一致。两处是分开手写的，改了一处另一处不会跟着变。
3. **SDK 版本**：`plugin-sdk.ts` 自上一个 tag 以来改过，`SDK_VERSION` 却没升。
4. **新增接口的权限**：相对线上 `api.lrrg.dev/openapi.json` 新增的每个接口，列出会话、管理员令牌、访客令牌、
   访客浏览、未登录各自能不能用（按 `route_policy.csv` 实际匹配）。这一项要人逐行判断：访客令牌默认能 GET
   一切，新的 GET 接口要不要禁；访客浏览只放行名单里的，新接口要不要放行。

发现的问题按普通改动开 PR 修进 `dev`，再进入第 3 步。

**这次发版改了数据格式**（新增或改动了 `crates/lanrurugi-server/src/upgrade_*.rs`、启动时的一次性回填，
或者 `git diff v<上一版本>..origin/dev -- crates/lanrurugi-storage` 里有存储格式变化）时，还要在 NAS
数据的副本上把启动转换演练一遍。只读地从 NAS 复制，绝不连 NAS 上正在运行的 Redis：

```sh
mkdir -p .upgrade-replay/database          # 已在 .gitignore 里，内容是真实书库的元数据，不要提交
ssh truenas 'sudo tar -C /mnt/apps/lanrurugi-beta/data/database -cf - appendonlydir' \
  | tar -C .upgrade-replay/database -xf -
podman run -d --name lrr-nas-replay --network host \
  -v "$PWD/.upgrade-replay/database":/workspace/.upgrade-replay/database:Z \
  docker.io/library/redis:<Dockerfile 里的 REDIS_VERSION>-bookworm redis-server --port 6390 \
  --dir /workspace/.upgrade-replay/database --dbfilename database.rdb \
  --appendonly yes --appenddirname appendonlydir
mise run upgrade-replay -- redis://127.0.0.1:6390 /workspace/.upgrade-replay/library
podman rm -f lrr-nas-replay
```

（Redis 的数据目录要在构建容器里以同一路径可见：转换前的完整备份是从 Redis 自己的数据目录复制 RDB。）
它按 `serve` 的顺序跑完所有启动转换和书库核对，再整套跑第二遍，输出每一步做了什么、花了多久。要确认：

- 第一遍每一步都成功，没有中断启动的错误；
- 第二遍每一步都是「无事可做」（`None` / 0），说明转换只做一次；
- 只写了一份 `pre-upgrade` 备份；
- 结尾没有残留：旧格式计数为 0，被淘汰的键已不存在。

耗时写进安装文档「升级」一节（「实测 1.3 万本档案的书库，这一版的转换约……」），让用户知道升级后第一次启动要等多久。

### 2. 处理 Dependabot

**每一步开始前都执行这一节**（第 3 步之前、第 4 步之前、第 5 步之前各一次）：

```sh
gh pr list --state open --author app/dependabot
```

- 有 PR：逐个合进 `dev`。多个 PR 改同一个 lockfile 时依次合并；冲突的那个留言 `@dependabot rebase` 让它自己重建。
- 合完再等 `dev` 的 CI 绿，然后继续原来的步骤。
- **如果此时版本号已经改过（第 3 步之后）**：依赖升级通常不改版本号，合并后确认 `Cargo.toml` / `Cargo.lock` 里的版本仍是这次要发的 `<版本号>`，再继续。
- 合并前先看 PR 内容：主版本升级要读 breaking changes，确认项目没有用到被删的选项或规则。
- **版本不同的实例之间必须照常显示和传输，iroh 升级（包括主版本）也一样。** 规则写在 `lanrurugi-share-proto` 的 `messages.rs`：
  - 判定只看对方协议版本是否不低于 `MIN_SHARE_ENGINE_VERSION`（`ShareEngine::is_compatible`），比我们新也照常处理；iroh 版本只用来显示，不要加回判定。
  - 协议版本 4 定下的消息（`Request` / `Response` / `RefusalReason` 的已有分支和它们用到的结构体）不能改形状、不能删、不能调顺序。新信息走 `extras.rs` 的尾部附加；新请求只能加在枚举末尾，旧版本会回 `UnsupportedVersion`，新版本收到这个回答要当作「对方不支持这个功能」，不能影响基本的显示和传输。
  - 回答带的引擎是对方自己的（`ShareEngine::answering`），出问题时客户端还会按对方报的引擎重发一次：这是为了兼容 beta.20 及更早那些要求完全一致的版本，不要删。
  - 合并 iroh 升级前先读它的互通说明。同一主版本内官方承诺互通，照常合并；会断开旧版的升级（通常是主版本），必须先做到和上一版仍能互连（例如过渡期同时跑新旧两套连接）才能合并，做不到就先不升。

例行扫描每周一次（`.github/dependabot.yml` 的 `interval: weekly`），实际落在周五 10:20 UTC 左右。发布前想拿到最新结果，可以在仓库 Insights → Dependency graph → Dependabot 里对各生态点 "Check for updates"。改动 `dependabot.yml` 并合进 `dev` 后，几分钟内会重新扫描一次，可能马上开出新 PR——所以查完不等于查完，下一个检查点还要再查。

### 3. 改版本号

开一个 PR 到 `dev`，改三处：

- `Cargo.toml` 的 `[workspace.package] version`；
- `Cargo.lock` 里所有 `lanrurugi-*` 包的版本；
- `apps/docs-site/public/versions.json` 开头加一条（`version`、`tag`、`date`、`prerelease`）。文档站构建时会按 git tag 重新生成这个文件，这里改的是仓库里的副本。

**改完版本号后 `dev` 就冻结了**：之后再有提交进入 `dev`（包括 Dependabot），按第 2 步处理，处理完继续第 4 步；版本号本身一般不用重改，除非依赖升级动了版本文件。

### 4. `dev` → `main` 的 PR

**建 PR 之前，先回到第 2 步查一次 Dependabot。**

标题 `release: <版本号>`，正文列出这次合入 `dev` 的 PR（从上一次 tag 算起）：

```sh
git log --oneline v<上一个版本号>..origin/dev
gh pr list --state merged --base dev --limit 20
```

标签用 `type: improvement` + `area: infra`。CI 全部通过后合并。

- 这个 PR 上会额外跑 `Docs (build + publish all three)`：按正式部署的方式构建文档站、API、SDK 和首页，再用 `mise run docs-check-indexing` 检查搜索引擎收录信号（规范地址、站点地图、会跳转或不存在的链接、旧版本是否退出索引）。它不通过就不要合并，否则问题会直接发布到线上。
- 如果 PR 显示 "head branch is not up to date"（`main` 上有 `dev` 没有的合并提交，分支保护要求 head 最新），用 `gh pr update-branch <PR>` 更新。这是纯历史合并，不改任何文件；更新后 CI 会重跑，等绿再合并。
- 推送到 `main` 时 `ci.yml` 会发布三个 Cloudflare Pages 站点：docs（`docs.lrrg.dev`）、API（`api.lrrg.dev`）、SDK（`sdk.lrrg.dev`）。docs 的最新版本放在根路径，`/v<版本号>/` 301 到根路径的同一页；旧版本在 `/v<旧版本号>/` 下，最近几个是静态文件，更早的由 Pages Function 从 R2 里的发布 zip 读出（#305）。
- 这时还没有 tag，但构建时会把正在构建的版本放进版本列表，「版本历史」页和版本选择器都已经有新版本。

### 5. 打 tag

**打 tag 前做最后一次检查**，两项都通过才继续：

```sh
gh pr list --state open                    # 应为空；有 PR 就回到第 2 步
git fetch origin
git show origin/main:Cargo.toml | grep -m1 '^version'   # 与要打的 tag 一致
```

然后在 `main` 的合并提交上打 tag 并推送：

```sh
git tag v1.2.3 origin/main
git push origin v1.2.3
```

`release.yml` 会先检查 tag 和 `Cargo.toml` 版本一致，不一致直接失败。之后构建镜像和各平台安装包，全部成功后才发布 Release。带预发布后缀（如 `-beta.7`）的版本推到镜像的 `beta` tag，Release 标为 pre-release；正式版推到 `latest`，同时也推到 `beta`，让跟 `beta` 的用户升到正式版。正式版镜像默认的更新渠道是「正式」，原样推到 `beta` 会让没手动设过渠道的 beta 用户从此收不到下一个 beta 的提示，所以 `beta` 上的是同一个镜像加一层 `ENV LANRURUGI_RELEASE_TRACK=beta`（不重新编译），`release.yml` 会核对两个平台的渠道都是 beta。原生安装包没有分渠道的下载地址，不受影响。

### 6. 发布后检查

- GitHub Release：`SHA256SUMS`、`docs-<版本号>.zip`、各平台的 `lanrurugi-<版本号>-*.tar.gz` 都在（`release.yml` 最后一步也会核对，FreeBSD 也在内）；
- 镜像：`ghcr.io/thelastfantasy/lanrurugi` 和 Docker Hub 上有 `<版本号>` 和 `beta`/`latest`（正式版两个都有）。Docker Hub 的仓库名取自仓库变量 `DOCKERHUB_IMAGE`（当前是 `jade913/lanrurugi`），不要按 GitHub 的组织名去猜；
- **发版后才能改的文档**：首页、文档站、API 和 SDK 站只在推送到 `main` 时发布。要等镜像或安装包真的能拉取后才能写进文档的内容（例如 1.0 时把示例从 `:beta` 改回 `:latest`、取消首页和安装页 stable 标签页的注释），在 tag 的 release 成功后按普通改动开 PR 合进 `dev`，再开一次 `dev` → `main` 的 PR 合并（标题 `docs: …`，不改版本号、不打 tag），线上才会更新。这次合并同样要等 `Docs (build + publish all three)` 通过。
- 文档站：`docs.lrrg.dev/` 是新版本（版本选择器选中它），`/v<新版本号>/` 跳到根路径，上一个版本在 `/v<上一版本号>/` 可以打开；API 站 `openapi.json` 的 `info.version` 是新版本号；SDK 站（`sdk.lrrg.dev`）右上角的版本是代码里的 `SDK_VERSION`；首页（`lrrg.dev`）的 compose 文本是第 1 步核对过的那份。

## 出问题时

- **release 失败**：失败前什么都不会公开。修好后（如需改代码，走 `dev` → `main`），删掉 tag 重新在新的 `main` 提交上打：

  ```sh
  git push origin :refs/tags/v1.2.3
  git tag -f v1.2.3 origin/main
  git push origin v1.2.3
  ```

- **忘了改版本号就打了 tag**：`release.yml` 第一步会失败。删 tag，补第 3 步，再从第 4 步继续。

- **tag 打完后才发现还有该合的 PR（例如 Dependabot）**：不删 tag、不重发已经公开的版本。把那个 PR 按第 2 步合进 `dev`，留到下一个版本；如果它是安全修复且需要尽快上线，直接发下一个 beta，而不是覆盖已发布的版本。
