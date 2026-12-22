# Plugin Contract: `quick_view` capability

下载插件（`type: "download"`）可选实现。在 `pluginInfo().capabilities` 中加入 `"quick_view"` 后，宿主才会调用下面两个导出。
网址匹配沿用插件的 `url_pattern` / `domain_match`；登录沿用 `login_from`。

## 参数（两个导出共用）

```ts
interface QuickViewArgs {
  url: string                     // 用户粘贴的地址
  customargs: unknown[]           // 插件设置，与 execDownload 相同
  user_agent_cookies?: { name: string; value: string; domain: string; path: string }[]
  user_agent_headers?: Record<string, string>
}
```

## openGallery(args: QuickViewArgs): Promise<QuickViewGallery>

```ts
interface QuickViewPageRef { url: string; headers?: Record<string, string> }

interface QuickViewGallery {
  title: string
  tags?: string                   // 逗号分隔，同 execMetadata 的 tags
  pages:
    | { kind: "list"; pages: QuickViewPageRef[] }                 // 每页地址都已知
    | { kind: "lazy"; count: number; state?: unknown }           // 只知页数，逐页 resolvePage
    | { kind: "archive"; url: string; headers?: Record<string, string> } // zip，宿主按段读取
}
```

## resolvePage(args: QuickViewArgs & { index: number; count: number; state?: unknown }): Promise<QuickViewPageRef>

仅 `lazy` 模式调用。`index` 从 0 开始；`state` 原样带回 `openGallery` 给的值。插件可在模块内缓存解析结果（工作进程常驻，
但随时可能被回收，缓存不能是正确性的前提）。

## 宿主保证

- 所有图片与压缩包字节由宿主经出站客户端获取，插件不传输图片；`headers` 原样附加。
- 同一插件的调用按命名空间串行；取图并发 ≤ min(插件域名规则 `max_concurrent`, 3)。
- 抛出 `PluginErrorException` 时，`message` 作为错误原因显示给用户。
- 未声明 `quick_view` 的插件永远不会被调用这两个导出；声明了但没有导出 → 视为不支持。
