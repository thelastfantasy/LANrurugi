# Contract: 插件 SDK 2.8.0 —— 转交、可选项、测试登录

全部是可选新增；SDK 2.7.0 的插件不改动照常工作。

## `DownloadResult` 新增两种互斥结果

`downloads` / `file_path` / `error` / `handoff` / `options` 五选一。

```ts
export interface DownloadResult {
  // …现有字段…
  /** 这些链接本插件下不了，请程序按网址转交给负责的下载插件。只允许一层：被转交的插件再返回
   * handoff/options 会失败。 */
  handoff?: HandoffItem[];
  /** 先让用户（或自动选择）选条目和下载源；程序带着 `selection` 再调一次 execDownload。 */
  options?: HandoffOptions;
}

export interface HandoffItem {
  /** 在这部作品里稳定的条目键（如 "v05"、"v01-04b"），程序用它拼档案来源，订阅用它去重。 */
  key: string;
  /** 显示用标签，如 "第 5 卷"。 */
  label: string;
  /** 下载源 id，与 options.sources 的 id 一致；显示「经由 …」。 */
  source: string;
  /** 一个文件就是一个元素；分卷按顺序列出。 */
  parts: HandoffPart[];
  /** 解压密码，从页面读出。 */
  password?: string;
}

export interface HandoffPart {
  url: string;
  /** 同一文件在同一下载源的备用链接，按顺序尝试。 */
  mirrors?: string[];
  /** 字节数，已知时填。 */
  size?: number;
}

export interface HandoffOptions {
  /** 作品名，显示在「等待选择：…」和组头上。 */
  title: string;
  /** 下载源，按插件建议的默认优先级排列。sample_url 是该源的任一链接，程序据此判断由哪个插件负责、账号是否配置。 */
  sources: { id: string; name: string; sample_url: string }[];
  items: HandoffOptionItem[];
}

export interface HandoffOptionItem {
  key: string;
  label: string;
  /** 所含卷号范围（含两端）；没有卷号的条目（番外、画集）省略。 */
  volumes?: { from: number; to: number };
  /** 同一卷的另一个版本（重传、修正版）时填 true，选择窗口默认不勾。 */
  variant?: boolean;
  /** 每个下载源上的这个条目。没有该源就不出现这个键。 */
  sources: Record<string, { parts: number; size?: number }>;
}
```

### 第二次调用

用户确认后，程序再调一次 `execDownload`，参数在原来的基础上多一个：

```ts
export interface DownloadHostArgs {
  // …现有字段…
  /** 只在确认选择后的那次调用里出现。插件按它返回 handoff（每个选中的条目一个），不要再返回 options。 */
  selection?: { item: string; source: string }[];
}
```

这次调用里插件应重新读页面，链接已失效的条目不返回（程序把缺的条目标为失败「站点上已没有这个条目」）。

### 订阅条目限定

队列项地址带 `#<key>` 时（订阅入队），插件照常解析作品页、返回完整 `options`；程序负责只保留这个条目。插件不需要处理片段。

## `PluginError` 新增

```ts
export interface PluginError {
  // …现有字段…
  /** 登录凭据过期：程序清掉登录缓存、重新登录并重试一次。 */
  relogin?: boolean;
}
```

## `PluginParameter.type` 新增 `"password"`

值照常在 `customargs` 里交给插件本身；程序不会把它返回给浏览器，也不写进活动记录。

## `PluginOptionsResult` 新增

```ts
export interface PluginOptionsResult {
  // …现有字段…
  /** 返回 options 的插件声明：它的页面提供哪些下载源（按默认优先级），设置页据此显示「下载源优先级 / 自动选择 / 选卷策略」和各源状态。 */
  handoff?: {
    sources: { id: string; name: string; sample_url: string }[];
  };
}
```

## 登录插件：`testLogin`

在 `pluginInfo().capabilities` 里声明 `"test_login"` 并导出：

```ts
export interface TestLoginResult {
  ok: boolean;
  /** 失败原因或一句话结论，直接显示。 */
  message?: string;
  /** 例：[{label: "账号类型", value: "会员"}, {label: "剩余流量", value: "812 GB"}] */
  details?: { label: string; value: string }[];
}
export type TestLogin = (args: { customargs: unknown[] }) => Promise<TestLoginResult>;
```

用已保存的设置调用，与 `execLogin` 同样的网络权限。

## rapidgator 插件（参考实现）

| 插件 | 要点 |
|---|---|
| `login/rapidgator.ts` | 参数：邮箱（string, required）、密码（password, required）。`execLogin` 调 `/api/v2/user/login`，返回 `headers: {"x-lrr-rapidgator-token", "x-lrr-rapidgator-premium"}`；`testLogin` 再调 `/api/v2/user/info` 给出账号类型、会员到期时间、剩余流量。网络权限 `rapidgator.net`。 |
| `download/rapidgator.ts` | `url_pattern` 匹配 `rapidgator.net/file/<id>` 与 `rg.to/file/<id>`；`login_from` 指向上面的登录插件。无令牌 → `error{settings:"login"}`「需要先配置账号」；非会员或 `delay > 0` → 「需要会员账号」`settings:"login"`；`401 Session not exist` → `relogin: true`；`404` → 「文件不存在」。成功返回一个 `downloads` 元素（`download_url`）。 |

## dlraw 插件（参考聚合站）

| 插件 | 要点 |
|---|---|
| `download/dlraw.ts` | `url_pattern` 覆盖已知域名（`dlraw\.(to|tv|ac)`、`dl-raw\.ac`），参数允许追加镜像域名。无 `selection` 时解析 `#listDL` 表格返回 `options`（条目键取文件名去掉扩展名后的卷号段，卷号范围从 `vNN`/`vNN-MM` 解析，带字母后缀或重复的标 `variant`）；有 `selection` 时返回对应的 `handoff`。`pluginOptions().handoff.source_order` 默认 `["rapidgator", "katfile", "turbobit", "frdl", "dailyuploads", "uploady"]`。 |
| `discovery/dlraw.ts` | `listing_url` = 作品页；每个条目一个候选，`source` = 作品页规范地址 + `#` + 条目键，`title` 用条目标签。 |
