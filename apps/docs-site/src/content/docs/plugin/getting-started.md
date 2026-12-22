---
title: 插件开发入门
description: 用 TypeScript 写 LANrurugi 的元数据 / 登录 / 下载插件。
---

LANrurugi 的插件是**单个 `.ts` 文件**，放在 `plugins/<类别>/` 下，或者通过设置页面/`POST /api/plugins/upload`
上传（会上传到 `plugins/custom/<类别>/`）。它在**独立的 Deno 子进程**里运行，只带插件自己声明的权限
（`--allow-net` / `--allow-read` 等），拿不到宿主进程的任何东西。

## 最小插件

一个插件文件必须导出恰好两样东西：

1. `pluginInfo()`——同步、无副作用，只返回插件自己的元数据：命名空间、名称、参数、声明的权限。
   宿主会用一个**零权限**的一次性子进程调用它，就为了读元数据，然后再按声明去申请真正的权限。
2. 对应类型的执行函数——`execMetadata`（元数据抓取）、`execLogin`（登录）、`execDownload`（下载）。

具体签名、类型与每个字段的含义，见 **[SDK 参考](../sdk/)**：它由 `deno doc` 直接从运行时会加载的那份
TypeScript 源码生成，所以不会和实际行为脱节。

## 权限

插件必须**预先声明**它需要什么，宿主才会授予什么。这是为了让一个行为异常或者恶意的插件没法拖垮宿主进程，
也没法读它不该读的文件。声明之外的任何网络/文件访问都会失败。

## 网站临时拒绝时重试

有的网站会在几秒内拒绝读取（比如回 400），过一会儿再读就好。这时不用自己写循环，直接用全局函数
`fetchWithRetry`（SDK 2.9.0 起），不用 `import`：

```ts
const response = await fetchWithRetry(url);
if (!response.ok) throw new PluginErrorException("Could not read the page", { status: response.status });
```

默认在被拒后分别等 2、5、10 秒再试，404 不重试。要改等待时间或判断条件，传第三个参数：
`fetchWithRetry(url, undefined, { waits_ms: [1000, 3000], retry_on: (r) => r.status === 429 })`。
它返回最后一次的结果，所以仍要自己检查 `response.ok`；网络本身出错（抛异常）不会重试。

## 调试

- 设置页面的插件列表会显示每个插件的 `pluginInfo()` 结果，包括它声明的权限。
- 插件调用失败时，宿主会把子进程的 stderr 一并记录；日志页面按类别可查。
- HTTP 请求走宿主中继，并按需最小化——插件发出的请求由宿主代理，因此插件不需要 `--allow-net` 之外的东西，
  也能被统一限流与记录。

## 下一步

- [SDK 参考](../sdk/)——所有导出类型与函数，含文档注释。
- [API 参考](../../api/)——`/api/plugins*` 下的端点（列表、上传、执行、导出）。
