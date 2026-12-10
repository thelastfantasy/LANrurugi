## 改了什么



## 关联 issue



## 检查

- [ ] 没有新增对外部资源的直接访问（Redis、文件、子进程、HTTP、插件池、Redis 键名字面量）；确需例外的写了理由 —— [docs/dev/resource-access.md](../docs/dev/resource-access.md)
- [ ] 档案与单行本的修改都经由书库（`state.lifecycle`）—— [docs/dev/library-lifecycle.md](../docs/dev/library-lifecycle.md)
- [ ] `mise run check` 通过；UI 改动交给维护者在预览环境确认
