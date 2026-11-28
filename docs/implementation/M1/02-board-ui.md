# M1-02 · 看板 UI 与拖拽

| 项 | 内容 |
|---|---|
| 所属阶段 | M1 |
| 依赖 | M1-01、M0-05 |
| 预计 | 1.5 天 |
| 对应需求 | FR-01、FR-02、FR-03；FR-12 延后到 M3-02 |
| 对应设计 | [§6.4](../../task-board-design.md#64-拖拽与乐观更新)、[§6.7](../../task-board-design.md#67-tauri-调用白名单) |
| 状态 | [x] 已完成 |

## 目标

- 7 个状态列、列头计数、横向滚动。
- 卡片展示标题、优先级、截止日期、标签（Should）。
- 跨列拖拽改状态，同列拖拽排序。
- 乐观更新 + 失败回滚。
- 键盘可聚焦卡片、打开详情；拖拽不是唯一操作方式。

## 涉及文件

```
src/features/board/{BoardPage.vue,BoardColumn.vue,IssueCard.vue,useBoard.ts}
src/features/board/{boardDrops.ts,boardDrops.spec.ts}   # 纯函数：落点、乐观放置、合并
src/api/{issues.ts,schemas.ts}                          # moveIssue + moveResult schema
src/stores/ui.ts                                        # openIssueId / dragOverColumn / hiddenColumns
crates/backend/src/modules/issues/{service.rs,api.rs}   # 修复同列移动的重放判定
```

## 实现说明

### 落点与乐观更新（`boardDrops.ts`）

- `resolveDrop` 把一次拖拽表达为「目标状态 + 前后邻居」，不计算 position。
  - 目标列从**缓存**读取并排除被移动卡片；`newIndex` 是该列在排除后的下标。
  - 卡片已不在列表、`fromStatus` 与缓存不一致、目标状态不在 `meta` 里，
    都返回 `stale`：提示并刷新，而不是猜测落点。
  - 落回原位返回 `noop`，不发请求。
  - 新建占位卡（`number === 0`）不参与拖拽，也不作为锚点。
- `applyDrop` 给乐观位置：两侧邻居取中点，单侧邻居按 1024 步进，空列为 1024。
  真实 position 一律由后端计算，这个值只影响渲染顺序。
- `applyMoveResult` 只覆盖 `status`/`position`/`revision` 与 `sibling_updates` 的
  position，避免用较旧的 move 响应覆盖并发编辑。

### 拖拽接线（`BoardColumn.vue`）

- 使用 `useDraggable`，`draggable: "article.card"`：SortableJS 移动元素本身，
  所以卡片必须是列表容器的直接子节点（没有逐卡包裹层）。
- `handle: ".drag-handle"`：只从卡片右上角的握把开始拖拽，卡片本体仍是点击
  打开详情的目标。`filter: "button, input, select, textarea"` 再兜底排除控件。
- `onMove` 返回 `true`：SortableJS 把 `!== false` 当作放行，裸 `emit` 的
  `undefined` 会被当成取消，必须显式返回。
- `onEnd` 用 `data-issue-id` 与 `newDraggableIndex` 读取落点；`from`/`to` 是列表
  容器（带 `data-status`），因为库在回调前已把 DOM 恢复原状。
- **跨列落点要移除源列里的旧节点**：`vue-draggable-plus` 在 `onEnd` 之前把被拖
  节点放回源列表，而缓存更新只让目标列重新渲染。若不清掉源列的那份，卡片会
  同时出现在两列，直到刷新才恢复。`onEnd` 里当 `to` 是别的列时直接移除该节点。
  这个问题只在真实浏览器出现：happy-dom 的渲染恰好会顺手丢掉那个节点，
  所以组件测试只能守不变量，不能复现。
- 拖拽结束后的那次 `click` 会在 250ms 内被忽略，避免放卡时顺带打开详情
  （`forceFallback` 走指针模拟时库不抑制该 click）。
- 归档确认框放在列表之外：SortableJS 的下标按兄弟节点计数，非拖拽子节点会
  污染 `oldDraggableIndex`。

### 请求串行化与失败回滚（`useBoard.ts`）

- 每个 issue 维护一条 promise 链：同一卡片的 move 依次执行，不同卡片并行。
- 每次执行前从缓存重读该卡片，用当前的 `revision` 与 `expected_status`，
  所以快速连拖的第二个请求以第一个请求的结果为准。
- 失败时把卡片放回移动前的列与 position，提示「移动失败，请重试」，
  并刷新列表（409 时缓存已不可信）。
- 仅当响应带 `sibling_updates`（触发了整列重排）才额外刷新，普通移动只用
  乐观更新 + 响应回写。

### 键盘与打开详情

- 卡片 `tabindex="0"`，Enter/Space 打开详情，卡片样式带 `:focus-visible` 焦点环。
- 卡片本体点击同样打开详情；「编辑 / 归档」按钮 `@click.stop` 不冒泡。
- 详情动作已接入 `ui.openIssueId` 与 `openIssue()`；M1-02 只放一个占位面板，
  面板内容归 M2-01（`IssuePanel.vue`）。

### 列隐藏

- `ui.hiddenColumns` 已预留并按 key 过滤列；M1-02 不提供开关与 localStorage
  持久化，这两项由 M3-02 交付。

## 后端修正（顺带修复 M1-01 契约缺陷）

真实拖拽暴露了 `move_issue` 重放判定里的一个缺陷：`insertion_index` 用
`position()` 取「第一张排在目标卡之前的卡」的下标，而不是「排在其之前的
卡片数量」。结果同列内**从下方拖到上方**时，上面那张卡会让当前下标算成 0，
被误判为「已在目标槽位」而直接返回原 issue——卡片不动。

- 改为 `filter(...).count()`，即卡片在含自身列表中的真实下标。
- 新增集成测试 `move_reorders_within_the_same_column`：同列上移、下移、
  以及重放仍幂等。原测试只覆盖「从别的列移入」，未覆盖同列重排。
- 旧行为没有任何文档承诺，属于实现缺陷，不改变 M1-01 的对外契约。

## 验收

- [x] 7 列顺序与后端 `meta` 一致，计数正确。
- [x] 跨列拖拽后状态立即变化，重启保持。
- [x] 模拟失败时卡片回到原位并提示。
- [x] 连续快速拖拽 10 次不重复、不错位。
- [x] 仅键盘可聚焦卡片并打开详情。

## 测试

- `boardDrops.spec.ts`（21 例）：落点解析（中间/列首/列尾/空列/占位卡/超出下标/
  陈旧来源/未知状态）、乐观中点与步进、服务端结果的合并与并发编辑保护、回滚。
- `BoardPage.spec.ts`（21 例，其中 9 例新增）：跨列、同列、空列、落回原位的
  no-op、失败回滚与提示、同一卡片快速连拖的串行化、跨列后只出现在一列、
  点击与键盘打开、握把与过滤器（按钮不启动拖拽）。
- 真实浏览器（Chrome DevTools Protocol + 真实后端，`scripts/board-smoke.mjs`
  形式的一次性脚本）：11 项检查全部通过——握把跨列拖拽、放卡不打开详情、
  无错误提示、`move` 返回 200、同列上移、点击/Enter 打开详情、卡片可聚焦、
  刷新后顺序保持、无控制台错误。跨列后重复卡片的问题即由这轮浏览器验证发现。

## 验证记录

- `npm test`：4 个文件、57 个用例通过。
- `npm run build`（`vue-tsc --noEmit && vite build`）：通过。
- `cargo test -p task-board-backend --offline --lib`：108 个用例通过（含新增同列移动用例）。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`：通过。
- 真实后端冒烟（临时库 + 独立 server）：同列上移/下移/夹在中间、空列移入、
  重放不递增 `revision`、陈旧 `expected_revision` 返回 409、未知锚点 404。
- 真实浏览器冒烟（Chrome headless + CDP，`npm run dev` 指向独立 server）：
  11 项检查全部通过，含握把拖拽、同列上移、刷新保持、键盘/点击打开、无控制台错误。

## 风险

- 拖拽期间不要触发卡片点击：握把限定 + 250ms 时间窗双重处理。
- 不要整板重渲染：乐观更新只替换列表数组，列组件按 key 复用。
- 跨列的旧 DOM 节点必须清掉，否则卡片重复；组件测试覆盖不到这一点（happy-dom
  会自行丢弃该节点），改动拖拽接线后请跑一次真实浏览器验证。
- `forceFallback` 会自建拖拽副本；如果后续改成原生 HTML5 拖拽，需要重新验证
  WebView 内跨列落点。
