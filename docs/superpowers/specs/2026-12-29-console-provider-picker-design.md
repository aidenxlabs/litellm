# Console 模型 Provider 可搜索下拉选择器设计文档

- **日期**：2026-12-29
- **工作量级**：小型改动（Small change）—— 纯前端 `console/` 组件与页面声明改造，零后端改动。
- **状态**：待审阅确认（Approved 后进入实施计划阶段）

---

## 1. 背景与意图（Intent & Why）

在控制台配置模型部署（Deployment）、测试连接、限制凭证可用提供商（Credential `allowed_provider`）、设置成本调整/估算以及筛选请求日志时，当前的 `Provider` / `Allowed provider` 字段均为普通单行文本输入框（`<input type="text">`）。

操作者在填写时无法直接看到当前网关实际注册了哪些模型适配器，既容易出现拼写错误，也不清楚标准适配器 `id` 与别名（`aliases`）之间的映射关系。

本次改动将这些入口统一替换为**可搜索下拉选择框（Combobox）**，动态读取网关已有的 `GET /admin/v1/meta/providers` 接口，展示所有已注册的模型 Provider 及其别名，支持点击点选与输入检索。

---

## 2. 目标、非目标与反目标（Goals / Non-Goals / Anti-Goals）

### Goals
1. **动态完整列表**：点击展开或通过键盘唤起时，从 `GET /admin/v1/meta/providers` 获取当前网关注册的全部模型适配器，按 `id` 字母序排列，并在同行辅助文本中展示其 `aliases`。
2. **即时搜索与别名归一**：支持大小写不敏感地同时按 `id` 和 `aliases` 子串过滤；点选或唯一匹配确认后，统一写入标准 `id`。
3. **视觉与交互统一**：复用控制台现有的下拉选择框视觉规范（右侧下拉箭头 `label + input[role='combobox']` 与 `.picker` 浮层列表）及键盘无障碍语义（`ArrowDown` / `ArrowUp` / `Enter` / `Escape`）。
4. **全量覆盖模型 Provider 入口**：覆盖控制台内所有真正填写“模型适配器 Provider”的 6 处表单字段与 1 处列表筛选器。

### Non-Goals
1. **不修改后端**：`GET /admin/v1/meta/providers` 已在 `crates/api-http/src/admin/models.rs` 中向所有已登录管理端身份（`AdminCaller`）开放，无需新增接口或权限点。
2. **不触碰非通用模型 Provider 字段**：
   - `usage` 页 Subscription Accounts 创建表单中的 `provider`（后端仅接受订阅制常量 `SUBSCRIPTION_BACKED_PROVIDERS = ["chatgpt"]`，不属于通用模型适配器列表）。
   - Search Tools 的搜索提供商（走 `/admin/v1/search-tools/providers`）与 Identity Providers 的身份源类型。

### Anti-Goals
1. **不在前端硬编码 Provider 名单**：网关可用适配器受编译期内置集合、运行时 `ProviderSpec` 以及启动禁用开关（`disabled_providers`）共同决定，硬编码必然产生前后端失步。
2. **不将 Provider 混入 26 位 ULID 的 `ObjectKind` 强校验**：现有 `ObjectPicker`、`requireWholeIds` 与 `ListBar.isWhole` 均假设对象主键满足 26 位 ULID（`WHOLE_ID`）。Provider 标识符是 `openai`、`anthropic` 等短字符串，强行并入 `ObjectKind` 会误触发“粘贴完整 ID”拦截。

---

## 3. 约束条件（Constraints）

1. **按需懒加载**：与 `ObjectPicker` 一致，仅在用户首次点击、聚焦输入或按方向键打开下拉列表时发起 `GET /admin/v1/meta/providers` 请求，不在表单初始挂载时无条件并发请求。
2. **测试与无障碍兼容**：
   - 底层输入控件保持 `<input type="text">` 形态并通过 `<label htmlFor={id}>` 绑定，确保现有集成测试（如 `getByLabelText(say('fields.provider'))` + `userEvent.type`）无缝工作。
   - 保持 `console/src/pages/pageRegistry.test.tsx` 中所有注册表契约（字段标签完备性、OpenAPI 必填属性对齐、`If-Match` 检查等）全部通过。
3. **严格国际化（`strictI18n`）**：所有可见文案与无障碍标签均通过 `console/src/i18n/locales/en.json` 提供，不引入硬编码裸字符串。
4. **异常静默降级**：当 `GET /admin/v1/meta/providers` 请求失败（网络或权限异常）时，控件自动退化为普通文本输入框（不挂载 `listbox`），允许用户手动输入并交由网关后端校验，不阻塞表单操作。

---

## 4. 方案对比与选型（Approaches）

| 方案 | 做法简述 | 优缺点与取舍 | 结论 |
| :--- | :--- | :--- | :--- |
| **方案 A（已选）**：独立可搜索下拉框（`ProviderPicker` Combobox）+ 显式字段类型 | 新增 `FieldType = 'provider'` 与 `ProviderPicker` 组件，复用 `.picker` 浮层与 `combobox` 样式，读取 `/admin/v1/meta/providers`，支持按 `id` 和 `aliases` 过滤展示 | **优点**：支持几十个适配器的快速检索、展示灰字别名、不污染 ULID 校验、不会误伤 `subscription_accounts` 同名字段；视觉与 `ObjectPicker` 完全一致。<br>**代价**：新增约百行独立选择器组件与对应单测。 | **采用**（用户已确认选 A） |
| **方案 B**：动态 `<select>` 原生下拉菜单 | 请求 `/admin/v1/meta/providers` 后渲染原生 `<select><option>` | **优点**：实现最薄。<br>**缺点**：适配器较多时滚动查找费力，无法打字搜索，也无法按 `aliases` 检索或分区展示别名提示。 | 放弃 |
| **方案 C**：静态 `choice('provider', [...])` | 在前端写死枚举数组复用 `FieldInput` 的 `choice` 分支 | **优点**：零新组件。<br>**缺点**：与后端注册表及配置开关脱节，且需在 `en.json` 为每个适配器维护翻译键。 | 放弃 |

---

## 5. 详细设计（Detailed Design）

### 5.1 覆盖入口清单

#### 表单字段（显式声明 `type: 'provider'`，在 `console/src/pages/specs/helpers.ts` 提供 `provider(name = 'provider', required = false)` 辅助函数）
1. **Models & Endpoints**（`console/src/pages/specs/models.ts`）：
   - Deployment 创建（`POST /admin/v1/deployments`）：`provider('provider', true)`
   - Deployment 详情编辑（`PATCH /admin/v1/deployments/{id}`）：`provider('provider')`
   - 草稿连接测试 `test_draft`（`POST /admin/v1/deployments:test-connection`）：`provider('provider', true)`
   - Credential 创建（`POST /admin/v1/credentials`）：`provider('allowed_provider')`
2. **Cost Tracking**（`console/src/pages/specs/models.ts`）：
   - 成本调整创建（`POST /admin/v1/cost-adjustments`）：`provider('provider')`
   - 成本估算 `estimate_cost`（`POST /admin/v1/pricing/estimate`）：`provider('provider')`

#### 列表筛选器
3. **Request Logs**（`console/src/pages/specs/usage.ts` & `console/src/pages/kit/ListBar.tsx`）：
   - `LOG_FILTERS` 中的 `'provider'` 筛选器（位于 `MoreFilters` 的 `answer` 分组内，同时兼容独立 `FilterBox` 场景）：在 `FilterField` 中识别 `name === 'provider'` 时渲染 `ProviderPicker`。

### 5.2 数据契约

请求：
```http
GET /admin/v1/meta/providers
```

响应结构（`ProvidersReply`）：
```ts
interface ProviderEntry {
  id: string;
  aliases: readonly string[];
}

interface ProvidersReply {
  providers: readonly ProviderEntry[];
}
```
前端收到后按 `a.id.localeCompare(b.id)` 稳定排序。

### 5.3 交互与状态机规则

```
┌───────────────────────────────────────────────────────────┐
│ Provider                                                  │
│ openai                                                  ▾ │
└───────────────────────────────────────────────────────────┘
┌───────────────────────────────────────────────────────────┐
│ anthropic                                                 │
│ azure_openai  azure                                       │
│ bedrock  bedrock_converse                                 │
│ openai                                                    │
│ vertex_ai  google_vertex                                  │
└───────────────────────────────────────────────────────────┘
```

1. **占位提示（Placeholder）**：
   - 表单必填字段：`Choose one`（`kit.chooseOne`）
   - 表单选填字段：`Not set`（`kit.notSet`）
   - 列表筛选器：不设必填，清空即代表不过滤该维度。
2. **展开与“已选值重开”体验**：
   - 点击输入框、按下 `ArrowDown` / `ArrowUp` 或输入字符时展开 `.picker` 浮层（`<ul role="listbox" aria-label={t('pickers.provider')}>`）。
   - **已选值重开全量展示**：当当前 `value` 已匹配列表中某个标准 `id`（例如编辑已有 Deployment 初始值为 `openai`，或刚点选完再次点击想切换），且用户尚未开始重新编辑输入时，展开的下拉列表展示**全部** Provider（当前选中项标记 `aria-selected="true"`），避免列表只剩当前一项导致无法切换；一旦用户改动输入文本，立即切换为按输入内容过滤。
3. **过滤匹配规则**：
   - 搜索词 `wanted = typed.trim().toLowerCase()`。
   - 命中条件：`entry.id.toLowerCase().includes(wanted) || entry.aliases.some((alias) => alias.toLowerCase().includes(wanted))`。
   - 列表项主文本显示 `<Text>{entry.id}</Text>`；若 `entry.aliases.length > 0`，在同行 `<span className="hint"><Text>{entry.aliases.join(', ')}</Text></span>` 显示别名。
4. **键盘与确认行为**：
   - 忽略输入法合成态按键（复用 `isComposing`）。
   - `ArrowDown` / `ArrowUp`：未展开时展开列表；已展开时循环移动高亮项并调用 `keepInView` 保持滚动可见。
   - `Escape`：当列表展开且非独立直选模式时，`preventDefault()` 并仅收起下拉浮层，不关闭外层侧边栏（`SidePanel`）或更多筛选面板（`HangingForm`）。
   - **唯一精确匹配归一（`meant`）**：当输入词非空，且列表中恰有一项满足 `id.toLowerCase() === wanted || aliases.some((a) => a.toLowerCase() === wanted)` 时：
     - 在列表展开状态下按 `Enter`（无方向键高亮项时）或输入框失焦（`onBlur`）时，自动选中该项并将值归一为标准 `entry.id`。
   - 点击任意 `<li role="option">`：填入 `entry.id`，收起列表（若传入 `onChoose` 则同步触发）。
5. **空态与加载态反馈**：
   - 加载中且尚无条目：`<p role="status" className="hint">{t('shell.loading')}</p>`
   - 接口返回空列表：`t('pickers.empty')`（`There are none yet.`）
   - 过滤无命中：`t('pickers.noProvider')`（`Nothing matches.`，避免复用带“An ID can be pasted here.”的 `pickers.none`）
6. **提交行为与历史兼容**：
   - 输入框每次变化实时通过 `onChange` 同步当前值（选填项清空文本即置为 `''`）。
   - 若用户输入的是别名并在失焦/回车时命中唯一 Provider，前端已自动归一为标准 `id`；若用户直接粘贴提交或接口列表尚未返回，网关后端（`ProviderDirectory::canonical`）同样支持标准 `id` 与别名解析，并对未知名称返回字段级 `422` 错误（由表单 `Failure` 展示），请求日志筛选（`ListBar`）亦自然支持手输历史已下线 Provider 名称查询。

### 5.4 国际化词条（`console/src/i18n/locales/en.json`）

新增两条文案（复用已有的 `fields.provider`、`fields.allowed_provider`、`kit.chooseOne`、`kit.notSet`、`shell.loading`、`pickers.empty`）：
- `"pickers.provider": "Providers"`
- `"pickers.noProvider": "Nothing matches."`

---

## 6. 留给实现者决定的细节（What's Left to the Builder）

1. **文件组织**：将 `ProviderPicker` 独立放在 `console/src/pages/kit/ProviderPicker.tsx` 还是与 `ObjectPicker.tsx` 同目录共享辅助函数（`isComposing`、`keepInView` 已在 `ObjectPicker.tsx` 导出，推荐独立 `ProviderPicker.tsx` 保持职责单一）。
2. **请求复用方式**：直接使用 `useLoad(..., opened ? 'meta/providers' : '')`，或在模块内附加轻量内存缓存避免同一页面多个表单重复请求（`GET /admin/v1/meta/providers` 载荷很小，两种方式均可）。
3. **测试组织**：在 `Panels.test.tsx`、`ListBar.test.tsx` 与 `models.test.tsx` 中补充交互用例的具体粒度和 Mock 方式。
