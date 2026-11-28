# M2-01 · 任务详情侧栏

| 项 | 内容 |
|---|---|
| 所属阶段 | M2 |
| 依赖 | M1-02 |
| 预计 | 1.5 天 |
| 对应需求 | FR-05、FR-06、FR-13 |
| 对应设计 | [§6.5](../../task-board-design.md#65-详情侧栏) |
| 状态 | [x] 已完成 |

## 目标

- 点击卡片从右侧打开面板，不离开看板。
- 编辑标题、描述、优先级、截止日期、标签；状态通过下拉调用 move。
- 自动保存（500ms 防抖），失败回滚。
- 归档确认；编号展示。
- `C` 打开新建，`Esc` 关闭；输入框聚焦时快捷键不生效。
- 关闭前 flush 未提交修改。

## 涉及文件

```
src/features/issue/{IssuePanel.vue,IssueFields.vue,useIssueDraft.ts,useIssueDraft.spec.ts}
src/features/board/issueCache.ts   # 新增：看板与面板共用的缓存写入
src/features/board/{BoardPage.vue,useBoard.ts,BoardPage.spec.ts}
src/stores/ui.ts                   # openIssueId（M1-02 已存在，未改动）
src/api/issues.ts                  # patch / archive / move（M0/M1 已有，未改动）
```

## 步骤

1. `openIssueId` 存 Pinia；点击卡片设置，`Esc`/遮罩清除。
2. `IssuePanel` 初始化本地 draft，字段变更立即反映在 UI。
3. 500ms 防抖调 `PATCH /api/issues/{id}`，只传变更的非 `status` 字段，并带 `expected_revision`；409 时刷新后重试。
4. 状态下拉调用 `POST /api/issues/{id}/move`，不能走 PATCH；成功后用返回的 issue + sibling_updates 覆盖缓存。
5. 保存成功：更新 Query 缓存中的 issue 与列表项。
6. 保存失败：回滚 draft 到上次已保存值；422 保留输入并显示字段错误。
7. 关闭面板前 `flush()` 最后一次修改。
8. 归档：二次确认 → `DELETE` → 移除缓存 → 关闭面板。

## 实现说明

### 状态归属

- 面板的 issue 仍然来自列表缓存：`useBoard` 用 `issueFromList(listCache, () => ui.openIssueId)`
  派生 `openIssueDetail`，不把 issue 复制进 Pinia（设计 §6.1）。
- 草稿只存在组件内（`useIssueDraft`），不进入服务端状态，也不进入 Pinia。
- `issueCache.ts` 把「同时写列表缓存与单条缓存」的助手抽出来，看板与面板共用同一份写入逻辑，
  避免两处各自合并导致列表与详情漂移。

### 草稿与自动保存（`useIssueDraft.ts`）

- `draft` 与 `saved` 分开：`saved` 是最后一次服务端确认的值，失败回滚以它为准。
  两者各自浅拷贝，避免把用户的输入直接写进 `saved`（否则回滚会「回滚到用户刚输入的值」）。
- 500ms 防抖后保存；同一面板的保存串在一条 promise 链上，**不会出现两个 PATCH 并发覆盖**。
- 保存时带 `expected_revision`；请求期间用户继续输入时，新的草稿会保留，不会被响应覆盖成旧值。
- 失败语义分两类：
  - 422：保留用户输入，把 `fields` 显示在对应字段上，同时重新置 dirty，改正后可自动再存。
  - 其他（网络/5xx/409）：回滚到 `saved`，显示「保存失败，已恢复上次保存的值」。
- `flush()`：关闭前调用。定时器还在等待时立即发请求；否则等待链上正在跑的请求，
  不重复发送同一份修改。
- `syncFrom(issue)`：仅在没有未保存修改时采纳服务器的新副本（例如看板拖拽改了状态）。
  写入时用 `restoring` 标记并 `await nextTick()`，让 watcher 先跑完再解除标记，
  这样程序性写入不会被当成用户按键触发一次多余的保存。

### 状态下拉

- `changeStatus` 先 `flush()`，再调 `moveToStatus`。顺序很重要：否则 move 的响应可能带着
  比刚保存更旧的 revision 回来。
- `moveToStatus` 把卡片插到目标列**末尾**（`before_id` = 该列最后一张，`after_id` = null），
  与 `boardDrops.resolveDrop` 对「拖到列尾」算出的锚点一致，复用 move 的排序与重排逻辑。
- 复用 `useBoard` 的 `enqueueMove` 链：同一条卡片的拖拽与下拉各自排队，不会互相竞争。
  该链接现在返回 promise，面板据此显示失败原因，而拖拽路径自行吞掉拒绝并走横幅提示。
- 链上存的是**已结算**的那一环（`run.catch(() => undefined)`），而不是可能被拒绝的原始链接：
  否则一次失败的移动会让该卡片之后的移动全部短路。调用方拿到的仍是原始链接，所以能报错。
- 若 `flush()` 未能成功保存（网络失败，或 422 留下的待修正输入），状态变更被**跳过**并给出提示。
  否则 move 会带着旧 `expected_revision` 在与用户刚刚的编辑竞态中发出。
- 移动成功后把 issue 与 `sibling_updates` 涉及的行镜像进单条缓存，面板立即看到新状态。

### 归档与面板生命周期

- 归档仍有二次确认（面板内先显示确认条，再发 `DELETE`）。
- 点击遮罩、`Esc`、关闭按钮都走 `requestClose`；面板在卸载时 `flush()`，
  因此**任何**关闭路径都保证最后一次输入被提交。
- 归档失败时面板必须保持打开并显示原因。最初的实现会在乐观删除后让列表缓存短暂不含该卡片，
  而面板从列表派生 issue，于是 `v-if` 一闪为假、面板被卸载重建，错误状态丢失。
  修法：归档请求期间把该 issue 存进 `archivedSnapshot`，`openIssueDetail` 优先读它；
  请求结束时清空。同时 `removeFromCache` 不再删除单条详情缓存。

### 快捷键（FR-13）

- `C`：看板级 `keydown`；焦点在 `input`/`textarea`/`select`/`contenteditable` 时不生效。
  面板打开期间也忽略 `C`——此时按 `C` 会切到新建并丢掉正在写的草稿，与「不丢数据」冲突。
- `Esc`：面板自己监听 `document`，`defaultPrevented` 时不再处理（嵌套编辑器优先）。

## 验收

- [x] 修改任一字段后关闭重开，值保持。
- [x] 卡片标题/优先级/日期同步更新。
- [x] 状态下拉调用 move，目标列位置正确；PATCH 不接收 status。
- [x] 后端不可用时修改回滚并提示。
- [x] 422 时不丢用户输入。
- [x] 归档后卡片消失，重启仍不出现。
- [x] 纯键盘可完成打开、修改状态、关闭。

## 测试

- `useIssueDraft.spec.ts`（10 例）：防抖前不发请求、连续输入合并为一次、失败回滚、422 保留输入与
  字段错误、`flush` 立即保存且不重发、`flush` 等待在途请求、两次编辑串行、撤销编辑不发请求、
  `syncFrom` 干净时采纳、脏时保留、成功保存后采纳服务端规范化后的副本。
- `BoardPage.spec.ts` 新增 18 例：面板字段与编号展示、防抖自动保存并同步卡片、PATCH 不带 status、
  下拉调用 move 并落到目标列、插到目标列末尾且不打乱既有顺序、失败回滚并提示、422 保留文本、
  关闭前保存、重开保持新值、Esc 关闭、遮罩关闭、面板内归档二次确认后关闭、归档失败保持面板、
  `C` 打开新建、输入框内 `C` 无效、面板打开时 `C` 无效、
  待保存字段保存失败时不执行状态变更、纯键盘完成编辑与改状态并 Esc 关闭。

## 验证记录

- `npm test`：5 个文件、85 个用例通过。
- `npm run build`（`vue-tsc --noEmit && vite build`）：通过。
- `cargo test -p task-board-backend --offline`：108 个用例通过（本次未改后端，作为回归基线）。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features --offline -- -D warnings`：通过。
- 真实后端冒烟（独立 `server` + 临时 SQLite）：创建任务 → `PATCH` 改标题/描述/优先级/截止日期成功且
  `revision` 递增；`PATCH` 带 `status` 返回 422 `validation_failed`；陈旧 `expected_revision` 返回
  409 `revision_conflict`；面板式 `move`（`before_id: null, after_id: null`）落到目标列；归档返回 200，
  归档后默认列表 `total` 为 0、`include_archived=true` 可查到该记录。

## 风险

- 不要在每次输入立即发请求；防抖 + 单飞。
- 关闭面板时若有未完成请求，要等待或标记，避免丢失最后一次输入。
- 面板的 issue 必须在**任何**请求期间保持可解析（见「归档与面板生命周期」）；
  以后若把面板数据源改成独立查询，要重新验证归档失败的路径，否则同样的「面板闪没」会复现。
- `draft` 与 `saved` 必须是两个对象；合并成一个会让回滚失去意义，改动 `useIssueDraft` 时请跑
  「失败回滚」用例回归。
