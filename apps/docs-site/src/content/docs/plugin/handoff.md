---
title: 转交下载
description: 聚合站插件把链接交给网盘插件下载，选卷选源，分卷与解压密码（SDK 2.8.0）。
---

有的网站自己不提供文件，只列出别处的下载链接：聚合站的一部作品页上有十几卷，每卷挂在好几个网盘上。
SDK 2.8.0 起，这类网站的下载插件不用自己去下，只要把链接**转交**出去，由程序交给负责那个网盘的下载插件。

## 为什么由程序转交

- **账号隔离**：网盘账号只在网盘插件和它的登录插件里，聚合站插件看不到。
- **网络权限**：聚合站插件只声明聚合站的域名，不需要访问网盘。
- **可替换**：换一个网盘插件、新增一个网盘，聚合站插件都不用改。程序只按 `url_pattern` 找插件。
- **只转交一层**：被转交的插件再返回转交或可选项，这一项会失败。

## 直接转交：`handoff`

`execDownload` 返回 `handoff`，每个条目一个链接（或一组分卷），每个条目在下载队列里成为一行：

```ts
export async function execDownload(args: DownloadHostArgs): Promise<DownloadResultShape> {
  return {
    handoff: [
      {
        key: "v05",                 // 在这部作品里稳定：程序用它拼档案来源，订阅用它去重
        label: "第 5 卷",
        source: "rapidgator",       // 显示为「经由 rapidgator」
        parts: [{ url: "https://rapidgator.net/file/…/Work_v05.rar.html", mirrors: ["…"] }],
      },
    ],
  };
}
```

程序为每个链接找负责它的下载插件（并带上那个插件声明的登录插件），由它换出真实地址再下载。
入库的档案来源是 `<作品页>#<key>`，所以同一条目下次会显示「已有」。

## 先让用户选：`options`

一部作品有很多卷、很多网盘时，先返回 `options`：

```ts
return {
  options: {
    title: "作品名",
    sources: [{ id: "rapidgator", name: "Rapidgator", sample_url: "https://rapidgator.net/file/0" }],
    items: [
      { key: "v01-02", label: "Work v01-02.rar", volumes: { from: 1, to: 2 }, sources: { rapidgator: { parts: 1 } } },
      { key: "v01-02b", label: "Work v01-02b.rar", volumes: { from: 1, to: 2 }, variant: true, sources: { rapidgator: { parts: 1 } } },
    ],
  },
};
```

- `sources[].sample_url` 是这个网盘的任意一个链接：程序据此判断由哪个插件负责、账号有没有配置，
  在选择窗口里标出「可用 / 账号未配置 / 没有插件」。插件自己不需要判断。
- `variant: true` 表示同一卷的另一个版本（重传、修正版），默认不勾。
- 程序算出哪些条目书库里已有，按用户设置的下载源优先级预填好。

用户确认后，程序再调用一次 `execDownload`，参数里多了 `selection: [{ item, source }]`。这次请重新读页面，
按选择返回 `handoff`；已经不在页面上的条目不要返回，程序会把它标为失败。

在 `pluginOptions()` 里声明 `handoff: { sources: [...] }`，设置页就会出现下载源优先级（拖动排序）、
自动选择和选卷策略；开启自动选择后不再询问，订阅追新卷时也用它。

## 分卷与解压密码

一个条目由多个分卷组成时，按顺序列出 `parts`；解压密码放在 `password`：

```ts
{ key: "v07", label: "第 7 卷", source: "rapidgator", password: "从页面读出的密码",
  parts: [{ url: "…part1.rar…" }, { url: "…part2.rar…" }, { url: "…part3.rar…" }] }
```

全部分卷下完后，程序用随附的 7-Zip 合并解压，入库为一个档案；某个分卷失败时，重试只重下这个分卷。
密码只用于解压，不会显示在队列或日志里。

## 网盘插件需要什么

网盘插件就是普通的下载插件：`url_pattern` 匹配它的文件链接，`login_from` 指向它的登录插件，
`execDownload` 返回一个 `downloads` 元素。另外几点：

- 账号的密码参数用 `type: "password"`：程序不会把它发回浏览器，也不写进活动记录。
- 登录插件导出 `testLogin` 并在 `capabilities` 里声明 `"test_login"`，设置页就有「测试」按钮，
  可以显示账号类型、到期时间、剩余流量这类信息。
- 登录凭据过期时（站点说令牌无效），返回带 `relogin: true` 的错误：程序会重新登录并重试一次。
- 账号问题（未配置、不是会员）的错误带 `settings: "login"`，队列行会直接链接到登录设置。

参考实现：`plugins/login/rapidgator.ts`、`plugins/download/rapidgator.ts`（网盘），
`plugins/download/dlraw.ts`、`plugins/discovery/dlraw.ts`（聚合站与订阅）。
