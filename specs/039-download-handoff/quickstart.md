# Quickstart: 039 转交下载验证

真实账号与作品页地址只放 `.env.local`，不写进仓库：

- `TEST_RAPIDGATOR_EMAIL` / `TEST_RAPIDGATOR_PASSWORD`（会员账号）、`TEST_RAPIDGATOR_FREE_EMAIL` / `_PASSWORD`（可选，免费账号）
- `TEST_RAPIDGATOR_FILE_URL`（一个小文件的 rapidgator 链接）
- `TEST_DLRAW_WORK_URL`（dlraw 作品页）

没设的变量对应场景跳过。开发容器运行、已登录；开发容器里 `7zz -h` 能运行。

## 阶段一

### 场景 1：测试登录（US1）

1. 设置 → 插件 → rapidgator 登录插件，填邮箱、密码，保存，点「测试」。
2. 期望：显示「会员」、到期时间、剩余流量；刷新设置页，密码框显示「已设置」，`GET /api/plugins/settings?namespace=login/rapidgator` 不含密码。
3. 把密码改错再测：显示站点给的「Login or password is wrong」。
4. 活动记录里这次设置保存的参数，密码显示为 `***`。

### 场景 2：粘贴 rapidgator 链接（US1）

1. 下载页粘贴 `TEST_RAPIDGATOR_FILE_URL`。
2. 期望：开始传输 ≤ 10 秒，字节进度、暂停 / 继续正常，完成后入库。
3. 免费账号：失败「需要会员账号」，行上有跳到 rapidgator 登录设置的链接。未配账号：失败「需要先配置账号」。

### 场景 3：令牌过期（R7）

1. 在 Redis 外手动让令牌失效（rapidgator 网页端退出所有会话，或用 `/api/v2/user/logout`）。
2. 再粘贴一个链接。期望：日志有一次重新登录，下载成功，队列行没有出现错误。

### 场景 4：转交（US2）

1. 放一个测试插件 `plugins/custom/download/handoff-fixture.ts`（`url_pattern` 匹配 `example.invalid/handoff`），`execDownload` 返回
   两个 `handoff` 条目：一个指向 `TEST_RAPIDGATOR_FILE_URL`，一个指向 `https://unknown-host.invalid/x`。
2. 粘贴 `https://example.invalid/handoff/1`。
3. 期望：组头「…（2 项）」可展开；第一项「经由 rapidgator」下载入库，档案 `source:` 为 `https://example.invalid/handoff/1#<key>`；
   第二项失败「没有能处理该网址的下载插件」。
4. 把测试插件改成转交给自己（链接也匹配它）：期望该项失败「只允许转交一次」。

## 阶段二

### 场景 5：选择窗口（US3）

1. 书库先有该作品的部分卷（按 `source:` 或标题）。粘贴 `TEST_DLRAW_WORK_URL`。
2. 期望：≤ 15 秒出现「等待选择：作品名」；选择窗口列头 rapidgator「可用」、katfile 等「没有插件」不可选；已有的条目标「已有」不勾，
   重传版不勾；「只选缺的卷」「全选」「按优先级重新填」按预期改勾选；底部汇总卷数和大小。
3. 勾两项、勾「下完自动建单行本」，确定。期望：组头「dlraw：作品名（2 卷）」，两个子行各自进度；全部完成后出现一个单行本。
4. 再次粘贴同一地址：刚下的两项标「已有」。

### 场景 6：分卷与密码（US4）

1. 用 `7zz a -v5m -pTEST123 -mhe=on` 做一个 3 分卷带密码的 rar/7z 测试包，放在任意可下载的地址；测试插件返回一个带 3 个 `parts`
   和 `password` 的 `handoff` 条目（直接下载的链接可用一个只返回 `downloads` 的测试网盘插件转交）。
2. 期望：3 个分卷下完 → 阶段「合并解压」→ 入库一个档案，页数正确；`<temp>/handoff/<id>/` 被删除。
3. 密码改错：失败「解压密码错误」，分卷保留；改对后重试，不重新下载分卷。
4. 中途让第 2 个分卷失败（停掉其地址）后恢复，重试：只重下第 2 个。

### 场景 7：自动选择与订阅（US5）

1. dlraw 插件设置：开启自动选择，策略「只要最新一卷」，rapidgator 排第一。粘贴作品页：期望不出现「等待选择」，直接下最新一卷。
2. 新建订阅，来源 dlraw，`listing_url` = 作品页；把书库里最新一卷删掉后运行订阅：期望自动入队这一卷并下载。
3. 关闭自动选择再运行：期望出现「等待选择」，只含这一卷。

## 回归

- 普通 E-Hentai / chaika 下载、快速查看、本地文件夹上传建单行本不受影响。
- `mise run clippy`（含资源访问基线）、`mise run docs-sdk` 后 SDK 文档有 2.8.0 的新字段。
