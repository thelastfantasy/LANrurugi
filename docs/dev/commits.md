# 提交消息

提交消息不只是给开发者看的：发版时 `scripts/release-changelog.py` 从两个版本之间的提交生成 GitHub
Release 正文，app 里的"新版本说明"弹窗显示的就是它。所以消息要写对，而且格式由 lefthook 的
`commit-msg` 钩子（`scripts/check-commit-msg.py`）强制检查，不合格的提交会被拒绝。

## 标题格式

```
类型(范围): 说明
```

- **类型**（必填，小写）：

  | 类型 | 用在 | 进更新说明吗 |
  |---|---|---|
  | `feat` | 用户能用上的新功能、新页面、新设置项、新快捷键 | 进"新功能" |
  | `fix` | 修正现有行为的错误 | 进"问题修复" |
  | `perf` | 用户能感到的性能改进 | 进"性能优化" |
  | `refactor` | 不改行为的结构调整（插件 SDK 等对外接口的变化也算） | 进"重构" |
  | `docs` / `test` / `bench` / `ci` / `build` / `chore` / `revert` | 文档、测试、基准、CI、构建、依赖与杂项 | 不进 |

- **范围**（可选）：小写的模块名，多个用逗号分开，如 `fix(reader,share)`。没有范围就连括号一起省掉，
  不要写空括号 `feat()`。`feat` / `fix` / `perf` / `refactor` 不用规格编号当范围（`feat(029)` 在更新
  说明里会原样显示成"029"）；`docs(029)` 这类规格文档提交可以。
- **说明**：写用户能看到的变化，中文，一行说完。

范围只写 `release` / `ci` / `docker` / `build` / `deps` / `rust` / `license` 的提交被当成发版流程本身，
不进更新说明；只改了网站、规格、文档、CI、测试、开发工具的提交也不进（完整列表见生成器开头的
`NOT_SHIPPED`）。

## 类型按"用户看到什么"选

类型描述的是这次提交给用户带来什么，而不是改动主要落在哪里：

- 加了新快捷键、新预览功能，即使代码量不大，也是 `feat`。
- 依赖升级本身是 `chore(deps)`，但如果它改变了用户能察觉的行为（例如 iroh 升级后与旧版互相分享不兼容），
  要用下面的 `Changelog:` 行写进更新说明。

## 一个提交里既有新功能又有修复

项目规矩是一批改动一个提交、不事后拆分（见 `CLAUDE.md`），所以一个提交里常常既有新功能又有修复。
这时标题按主要部分选类型，再在**正文**里用 `Changelog:` 行逐条写出要进更新说明的内容：

```
fix(recycle,library): 同内容重新入库后不再被误删；首页页面预览

Changelog: fix 同内容重新入库后不再被启动修复误删
Changelog: feat 首页鼠标指着档案按 1～9 预览第 n 页
```

- 每行一条：`Changelog: <upgrade|feat|fix|perf|refactor> 说明`。
- `Changelog: upgrade`：升级时**需要管理员动手或必须知道**的事（新增要挂载的目录、不能退回旧版的数据转换），
  在更新说明里排在最前面的「升级须知」。只用在 `Changelog:` 行，不能当提交标题的类型。写清要做什么，
  例如「compose 里新增挂载 `…/cache:/home/koyomi/lanrurugi/cache`」。
- 提交里只要有 `Changelog:` 行，生成器就只按这些行列条目，标题和改动的文件都不再参与判断。
- `Changelog: none`：整个提交不进更新说明（例如标题是 `fix` 但用户看不到任何变化）。
- 能在做完一个功能时就提交的，仍然优先分开提交；`Changelog:` 行是给已经混在一起的改动用的。

## 替换同一版本里先前的条目

一个功能分几次提交做完时（第一次已经合并进 `dev`，不能再改那个提交），用 `Changelog-Replace:` 行改写
先前那条，更新说明里就只出现一条：

```
feat(upload): 拖入文件夹上传

Changelog-Replace: f9e0e1dc#1 feat 本地上传可一次选择多个文件或直接拖入文件夹，最多 3 个同时上传
Changelog-Replace: f9e0e1dc#2 none
```

- 写成 `Changelog-Replace: <提交哈希>#<第几条> <upgrade|feat|fix|perf|refactor> 新说明`。第几条按那个提交里
  `Changelog:` 行的先后数（从 1 开始）；那个提交没有 `Changelog:` 行时，它的标题就是第 1 条，`#1` 可省略。
- 新说明写成合并后的完整一条，不是只写增加的部分。条目留在原位置，后面同时链接新旧两个提交。
- `none` 删掉那条（它的内容已经写进别的条目时用）。
- 同一条被替换多次时以最新的为准。旧条目已在上一个版本发布过时，替换行在本版本里作为一条普通条目列出。
- 同一个提交里可以既有 `Changelog:` 行也有 `Changelog-Replace:` 行；只有 `Changelog-Replace:` 行时，这个提交
  不再另外按标题列条目。
- 钩子会检查写法，以及那个提交和第几条是否存在。PR 用合并提交（不是 squash）合进 `dev`，提交哈希因此不会变。

## 钩子查不了的部分

钩子只查格式（类型、范围、`Changelog:` 行的写法），判断不了"这到底算新功能还是修复"。写提交时对照上面的
表自己判断；拿不准时，用 `python3 scripts/release-changelog.py --no-translate --output /tmp/notes.md`
生成一份看看这次提交会出现在哪一栏。
