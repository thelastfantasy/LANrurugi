简体中文 | [English](./README.en.md) | [日本語](./README.ja.md)

# LANrurugi

[![CI](https://github.com/thelastfantasy/LANrurugi/actions/workflows/ci.yml/badge.svg?branch=dev)](https://github.com/thelastfantasy/LANrurugi/actions/workflows/ci.yml)
[![CodeQL](https://github.com/thelastfantasy/LANrurugi/actions/workflows/codeql.yml/badge.svg?branch=dev)](https://github.com/thelastfantasy/LANrurugi/actions/workflows/codeql.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#许可证)

[主页](https://lrrg.dev) · [在线演示](https://demo.lrrg.dev) · [文档](https://docs.lrrg.dev) · [API 参考](https://api.lrrg.dev) · [插件 SDK](https://sdk.lrrg.dev)

自托管的漫画 / 同人志库管理器。Rust 后端 + React 前端，从零重写 [LANraragi](https://github.com/Difegue/LANraragi)。

## 与 LANraragi 的关系

从 LANraragi 迁过来：在 LANraragi 里导出备份 JSON，挂上同一个漫画目录，在「设置 → 备份/还原 → 从 LANraragi
导入」里导入即可，标签语法照旧。LANrurugi 不再直接读写 LANraragi 的 Redis，也不保证与 LANraragi 的 HTTP API
兼容（为 LANraragi 写的第三方客户端可能需要修改）；数据只能从 LANraragi 迁入，迁不回去。重写是为了性能与可靠性：Rust + Tokio 让缩略图 / OCR / 图像对比真正跑满多核，下载从插件
沙箱搬进宿主进程，才有字节级进度与按域名限速。逐项差异（包括刻意保留的）见
[docs/comparison-with-lanraragi.md](./docs/comparison-with-lanraragi.md)。

## 能做什么

- **库与阅读**：分类、标签、阅读进度、全文搜索与标签过滤；书架 / 网格 / 列表视图，界面支持 14 种语言。每本书（及单行本、批量选中的多本）有统计信息：文件格式与大小、内部文件数、图像类型占比与平均大小、入库与修改等时间、来源（上传 / 下载 / 订阅 / 分享 / 扫描 / 拆分，也能在搜索框里用 `origin:` 按来源筛选，逗号连写表示任一种），以及按读者（登录设备、令牌、可选的匿名访客）区分的查看次数、看得最多与停留最久的页，可下载为 CSV / XLSX。多选档案时支持 Shift 连选、Ctrl+A 全选当前页（连按两次全选所有页）、`*` 反选、Ctrl+- 清空，按 `?` 查看全部快捷键。
  损坏档案扫描能快速找出截断或打不开的文件，书库里标出并可用 `is:damaged` 筛选，集中移入回收站或替换后重新检测。
  搜索索引由档案记录直接推出，启动后与每天各自动核对一次，搜不到、搜出已删除的条目会被修复并记入活动记录。
  重复档案检测默认比封面；深度扫描再逐页比对内页，换过封面、重新压缩过的同一本也能找出，单行本与它收录的单篇标为包含关系、不建议删除。单本档案概览里也能「检查重复页」：字节完全相同或画面相同（不同分辨率/压缩）的页面会列出，附分辨率、色域、DPI、清晰度等信息并建议保留更清晰的一份；尚未清理的档案带标记，首页有快捷筛选和 `has:duplicate-pages` 搜索。批量处理里选中的几本也能直接送进同一个逐页智能对比（只看，不做删除决定）。批量处理里还能「查缺卷」：AI 把选中的档案按系列分组，算出每个系列缺哪几卷，不属于系列的单独列出；可以在提示里写「最新出到第几卷」或贴网址；开启联网搜索时 AI 会自己搜索，顺着链接和维基百科等书目网站找卷目录；缺的卷号点一下就能到自己设置的站点去搜（默认带 Google）；同一作品里你一本都没有的续篇、外传也会单独列出来。
- **插件**：元数据、下载、登录三类插件跑在 Deno 子进程里，按命名空间隔离权限；也能让 AI 向导按站点生成新插件。设置页的「标签工具」可以按命名空间和词汇查找现有标签，让 AI 辅助匹配或生成符合命名习惯的英文标签，并永久登记（没有档案关联也会出现在自动完成里，以后删除关联档案也保留）。
- **下载**：字节级进度、暂停 / 断点续传、按域名并发上限与限速；本地上传时可以随意切到别的页面继续浏览，进度缩在左下角，拖入的文件夹可在传完后自动建成单行本；队列里能看清排队、传输、入库各花了多久，右键或长按可以把任务移到最前 / 最后或上下移一位，等待中的任务按列表顺序开始。订阅自动追更（发现新作 → 规则判定 → 入队），候选先预览再决定。聚合站的作品页可以按卷选下载源，链接转交给网盘插件用你的会员账号下载（目前有 Rapidgator），分卷压缩包和解压密码下完自动合并解压，订阅能自动追新卷。新版本覆盖旧版本时，书签、图章和阅读进度按页面内容跟到新版本的同一页（换了文件名、加了页、换了分辨率都能找回），覆盖过的档案可用 `is:updated` 搜出来，概览里能只看或高亮这次更新内容有变化的页（按文件内容比对，不受改名、换顺序影响）；批量处理里可以一次检查选中档案的版本链，缺的补上，并直接开启自动更新；书库卡片和阅读页概览会提示来源站点上有更新的版本，一键下载，并在后台自动补全版本链（打开即显示更新提示，历史随后出现）。
  入库时核对长度与整文件 BLAKE3 指纹、落盘后才删源，断电或复制出错都不会丢掉唯一的一份。
  快速查看：粘贴 E-Hentai 画廊或 chaika 档案地址，不下载就直接用阅读器读（chaika 的压缩包只按段取需要的那几页），看完觉得值得留下再一键加入下载队列。
- **分享**：把档案或单行本分享给别人，对方在浏览器里读、下载，或用自己的 LANrurugi 直接导入 —— 直连、打洞、
  中继兜底，不依赖第三方服务。
- **页面内翻译**：OCR → 擦除原文 → 排版回填，云端 API 或本地模型均可，字体按卷缓存。
- **电子书**：PDF、EPUB、MOBI/AZW3、DjVu、FB2、TXT 与压缩包一起入库、一样阅读。
- **回收站与安全密码**：删除先移入回收站（保留期 / 容量可配），恢复时带回标签、分类、书签和阅读进度；
  删掉的文件又重新下载或上传回来时，回收站里的旧记录会合并到新的那本上（下载自动合并，上传时询问）；
  永久删除与清空回收站需要单独的四位安全密码（连续输错会锁定），忘记可用登录密码或命令行重置；
  彻底删除后除了活动记录不留任何痕迹。
- **备份与删除安全网**：定时 RDB 快照与 JSON 导出，计划用 cron 表达（可到秒），按实例时区解释；列表里能看内容
  摘要、加备注、钉住不被清理。每次删除都会先记台账，清理数据库等不经过回收站删掉的档案记录，连同标签、简介与阅读进度
  都能在回收站页恢复（分类、书签要靠快照回退）；一次清理超过总数的四分之一会先拦下来要求确认。
- **原生安装包**：Linux（x86_64 / aarch64）、macOS（Apple Silicon）、FreeBSD，一行命令安装（`curl -fsSL https://lrrg.dev/install.sh | sh`），自带自检命令，不需要容器。
- **资源占用**：按机器或容器的内存自动选择图片处理档位，小内存设备也能跑；设置里可强制低内存模式，以速度换内存。
- **资源监视**：独立的 `/resources` 页面（设置页有入口），打开才采样、关掉即零占用 —— 服务进程与插件进程的 CPU / 内存、cgroup 的
  anon / file / slab 与 PSI 压力、进程树、本地模型进程、队列耗时、Redis 计数都在一屏；主进程内存还能拆成
  “分配器在用 / 空闲未归还”、按区域的常驻分布，以及按用途（推荐向量、插件缓存、任务结果……）的估算；任务控制台
  显示每个任务运行期间的内存增量，资源页按任务类型汇总；每个数字带窗口与来源，
  读不到的显示 `—` 而不是 0。反馈包可以一起带上当时的资源快照（`resources.json`，已脱敏）；debug 构建的进程名
  会标出 `(debug)`。

## 快速开始

```sh
docker run -d --name lanrurugi -p 3000:3000 \
  -v /path/to/manga:/home/koyomi/lanrurugi/content \
  -v /path/to/lanrurugi-data:/data \
  -e LANRURUGI_DATA_DIR=/data \
  ghcr.io/thelastfantasy/lanrurugi:latest
```

两个挂载点：书库，和一个 `data` 目录（缩略图、缓存、Redis 数据库、模型、日志、活动记录归档都在里面）。
设了 `LANRURUGI_DATA_DIR` 就以它为准，镜像里那几条单路径变量（`LANRURUGI_THUMB_DIR` 等）会被覆盖，
不需要再手工清空；不设时仍按原来的单条路径（`/home/koyomi/lanrurugi/{thumb,cache,database}`、`/log`）走；
其中 `cache`（页面指纹等可重建的数据）是 beta.15 新增的，老部署请在 compose 里补一行挂载，不挂也能用，只是重建容器后要重新生成。

打开 `http://<服务器地址>:3000`。镜像自带 Redis，不需要额外的数据库容器；更完整的 compose（含 NAS 面板、
反向代理、从 LANraragi 迁移的步骤）见[文档站「安装」](https://docs.lrrg.dev/guide/install/)。

镜像有三个通道：`:latest` 跟随正式版，`:beta` 跟随测试版（发布正式版时也会更新到正式版），`:edge` 跟随 `dev` 分支的最新代码
（可能坏，别指向正式书库）。

> **默认管理员密码是 `kamimamita`**（与 LANraragi 一致）。首次登录后立刻在设置页改掉，不要把默认密码的实例
> 暴露到局域网外。

## 文档

- 用户指南：<https://docs.lrrg.dev/>
- API 参考：<https://api.lrrg.dev/> —— 由服务端路由生成的 OpenAPI
- 插件 SDK：<https://sdk.lrrg.dev/>
- 给 AI 工具读的入口：<https://lrrg.dev/llms.txt>

## 参与贡献

见 [CONTRIBUTING.md](./CONTRIBUTING.md)：工具链固定方式、构建与测试命令、提交前必须通过的检查。设计文档在
`specs/` 下，每个功能一份 `spec.md` / `plan.md` / `tasks.md`。

## 变更记录

每次打 `v*` tag，CI 会从提交历史生成中英双语发布说明（应用内升级提示读的也是它）：
[Releases](https://github.com/thelastfantasy/LANrurugi/releases)。

## 许可证

MIT 或 Apache 2.0，二选一 —— 见 [LICENSE-MIT](./LICENSE-MIT) 与 [LICENSE-APACHE](./LICENSE-APACHE)。
