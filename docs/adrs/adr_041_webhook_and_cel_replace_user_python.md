# ADR 041: 用 CEL 与 webhook 取代旧系统的用户 Python 代码

Status: Accepted **[设计方决定]**（设计 ADR-031，P8 计划 Task 45、46、44）

## Context

设计 §14 的编号为 ADR-031，仓库内编号取 041（见 D38，映射在设计 §14）。依据：设计 §2.4（网关进程不执行用户 Python）、§8.20.8、§8.20.9、附录 A.3.2。实现位置：`crates/infra-guardrails-saas/src/generic_api.rs`、`crates/infra-guardrails-local/src/cel/`、`crates/domain/src/guardrails/cel_cost.rs`。

旧系统的 `custom_code` guardrail 与 secret manager 用户类让用户提交任意 Python，在受限沙箱内执行，沙箱里的 `http_request` 原语可以发出网络请求。新系统的网关进程不执行用户代码，也不读取旧配置。

## Decision

规则类需求用 `cel_rule` 驱动。程序是返回 `{action, reason, texts?}` 的 CEL 表达式，或 `[{when, action, reason}]` 规则列表，保存时执行编译期检查（源长度、AST 节点数、嵌套深度、推导式层数与范围、静态 cost 估算，超限 422 并带数字），运行在有界线程池上，有软期限与硬期限，输入与结果有上限，正则用线性时间的 `regex`，不提供 http 函数。需要网络调用的逻辑用 `generic_guardrail_api` webhook：必须 https，经 `UrlPolicy` 且禁止重定向，TLS 校验不可关闭，响应不超过 1 MiB，请求带 HMAC 签名，发送的数据类别由实例声明且全局 webhook 对组织生效需要同意，响应只能改写请求中出现的位置，不能改 model、principal 或路由。旧 `custom_code` 实例不导入不转换。

## Alternatives Considered

**在网关里保留受限 Python 沙箱**。违反设计 §2.4，沙箱逃逸的后果落在持有全部凭证的进程里

**只提供 webhook，不提供 CEL**。关键词、正则、字段条件这类规则也要部署一个服务，成本过高，且每次检查多一次网络往返

**用 WASM 运行用户代码**。引入新的运行时与 ABI，旧代码无法自动翻译，收益不足以覆盖复杂度

## Consequences

Benefits:

- 网关进程内没有用户代码执行，攻击面可枚举
- 规则类需求的静态 cost 在保存时就能拒绝，运行期有三层兜底

Costs:

- 用户要用 CEL 或 webhook 重写旧规则，没有自动迁移
- CEL 求值不受运行时 cost 限制，靠静态估算、输入上限与线程隔离三层补（[协调方按推荐裁定 2026-12-07：ruling 185] 解释器由 `cel-interpreter` 0.10 换成 `cel` 0.16.1；它提供的 `Interrupt` 与迭代预算未启用，三层不变，作为后续项记录）
- [协调方按推荐裁定 2026-12-07：ruling 190] 接受 `cel` 0.16 的 CEL 规范语义，但 `&&`、`||` 在求值前改写成条件式，出错的操作数不会被另一侧吸收成放行结论；旧引擎下保存的表达式在首次载入时按写入检查重检，不通过即失败关闭并记 ERROR 日志
- 秘密读取在启动关键路径上，不提供 webhook 形式的 secret 后端
