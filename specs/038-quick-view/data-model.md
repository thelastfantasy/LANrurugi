# Data Model: 快速查看第三方画廊

全部只在服务进程内存与 `<temp>/quickview/` 里，不写 Redis，无迁移。

## QuickViewSession（`api::quick_view::Session`）

| 字段 | 说明 |
|---|---|
| `id` | `QV` + 32 位十六进制（uuid simple），作为阅读器的「档案编号」和转码缓存键 |
| `owner` | 发起者的登录标识（会话 id 维度）；只有同一登录会话能复用 |
| `url` | 用户粘贴的地址（原样） |
| `plugin` | 负责的下载插件命名空间 |
| `title` / `tags` | 插件给的标题与标签（逗号分隔串，和插件元数据结果同格式） |
| `source` | `Pages::List(Vec<PageRef>)` / `Pages::Lazy { count, state }` / `Pages::Archive { zip: RemoteZip }` |
| `page_count` | 页数（Archive 为目录里图片条目数） |
| `page_names` | 每页的显示名：List/Lazy 为 `0001`…；Archive 为 zip 内条目名 |
| `created_at` / `last_used` | 建立与最后访问时间（`last_used` 每次请求刷新） |

规则：
- 同一登录会话 + 同一地址 → 复用未过期的会话（重复点「快速查看」不重复解析）。
- `last_used` 超过 2 小时 → 回收：从表中移除并删除 `<temp>/quickview/<id>/`。
- 进程重启 → 表为空；首次建会话时清空遗留目录。

## PageRef

```text
{ url: String, headers: Vec<(String, String)> }
```

Lazy 模式下第 N 页的 `PageRef` 由插件 `resolvePage` 给出，宿主不缓存地址（地址可能带时效签名），只缓存取到的字节。

## RemoteZip

| 字段 | 说明 |
|---|---|
| `url` / `headers` | 插件给的压缩包地址与请求头 |
| `len` | 文件总长（来自 206 的 `Content-Range`） |
| `directory` | 末尾段与目录段（`Bytes` 片段，常驻） |
| `entries` | 页面名 → `(header_start, span_len)`（由 `zip_entry_span_from` 求出） |

读某页：复制常驻片段 + 一次按段请求取回该页整段 → 稀疏文件 → `zip_entry_from`。页面片段用后即弃，只保留目录。

## 原始页面缓存（`quick_view::cache`）

`<temp>/quickview/<session id>/<index:05>.bin`：站点返回的原始字节，原子写入（临时名 + 改名）。所有会话合计只保留最近写入的 100 张（`KEEP_ORIGINALS`），超出即删最旧的；转换后的图留在转码缓存里，阅读器再要某页时先找转码缓存（`archives::cached_rendering`），找到就不需要原图，也不再去站点取。原图大小记在会话内存里，供文件信息栏显示。
转码结果另存于 `<temp>/resize_page/`（沿用 `resize_cache_path`，键为会话编号 + 页面名）。两处都在 `tempmaxsize` 回收清单里。

## 页面编号

阅读器的页面路径参数 `path`：List/Lazy 为四位十进制序号（`0001` 起），Archive 为 zip 条目名。服务端用 `page_names`
反查序号，不接受清单外的名字。
