# 前端组件：优先用 common-ui

界面上的控件先从 `apps/frontend/src/components/common-ui/` 里找现成组件，找不到合适的才写 HTML 原生元素。

**为什么**：common-ui 的组件已经处理好了五套主题的颜色、和文字对齐的位置、键盘操作和无障碍属性。直接写原生 `<input type="checkbox">`，在不同主题下的样子和别处不一致，对齐也要再调一遍。

## 对照表

| 要做的东西 | 用这个（`@/components/common-ui/…`） | 不要直接写 |
|---|---|---|
| 复选框 | `Form` 的 `Checkbox`；带文字说明的用 `CheckboxField` | `<input type="checkbox">` |
| 单选 | `Form` 的 `RadioGroup` + `RadioItem` | `<input type="radio">` |
| 开关 | `Form` 的 `Switch` | 自己拼的开关样式 |
| 下拉选择 | `Form` 的 `Select` | `<select>` |
| 文本框 / 多行文本 | `Form` 的 `Input`（多行用它的 multiline 形式）、`InputGroup` | 新写的 `<input type="text">` / `<textarea>` |
| 数字输入 | `Form` 的 `NumberInput` | `<input type="number">` |
| 日期时间 | `Form` 的 `DateTimeField` | `<input type="date">` |
| 滑块 | `Form` 的 `Slider` | `<input type="range">` |
| 按钮 / 图标按钮 | `Form` 的 `Button`、`IconButton`、`IconButtonWithTooltip`、`SplitButton` | 新写的 `<button>` |
| 弹窗 / 底部弹层 / 抽屉 | `Display` 的 `Modal`、`BottomSheet`、`Drawer`、`ConfirmSheet` | 自己写的遮罩层 |
| 提示气泡 / 浮层 / 菜单 | `Display` 的 `Tooltip`、`Popover`、`Menu`、`PopupMenu` | `title` 属性当提示、自己定位的浮层 |
| 可拖动排序的列表 | `Display` 的 `SortableList` | 自己接拖放库 |
| 折叠区 | `Display` 的 `Disclosure`、`AccordionRow` | `<details>` |
| 标签页 | `Tabs` | 自己切换的按钮组 |

## 规则

- 新代码和改动到的代码都按上表来。改到一个文件时，顺手把你动过的那几行里的原生控件换掉，不要求一次清理整个文件。
- common-ui 缺你要的变体时，扩展那个组件（加一个属性），不要在页面里另写一份。
- 组件基于 `@base-ui/react`，写法先查 https://base-ui.com/llms.txt；状态样式优先用 Tailwind 的 `data-[状态]:` 写法。
- 例外：沿用旧版界面的 `.stdbtn` / `.stdinput` 类、还没迁移的旧页面可以保持原样；但在这些页面里**新加**的控件仍按上表选。
