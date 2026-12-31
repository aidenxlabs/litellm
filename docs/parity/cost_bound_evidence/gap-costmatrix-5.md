# 费用上界能力矩阵证据（lane gap-costmatrix-5）

- 依据：用户裁定 252（2026-12-11），P5 OD-10 方案 B；P5 计划第 25 行"费用上界纪律"；设计 §7.3.8"样板 provider 费用上界与未知用量核对能力矩阵"的口径与 §7.4.5。
- 核对日期：除 byteplus 行（**2026-12-30**，其中 Messages 流式用量 **2026-12-31**）与 tencent 行的 Responses、向量、Messages 流式用量部分（**2026-12-31**）外全部为 **2026-12-11**。只认 provider 自己的文档、OpenAPI 或官方 GitHub 源码。
- 摘录方式：标"直取"的摘录由 `curl` 取回页面原文后逐字检索得到；标"提取"的摘录来自 WebFetch 对页面的提取结果（子代理取得，未逐字复核），只用于值未改动的格。
- 判定口径（协调方统一证据标准，2026-12-11 收紧）：`output_cap_enforced = true` 只在官方文本明确说明生成到该上限即停止（如 finish_reason = "length" / stop_reason = "max_tokens" 的说明，或明确的硬上限）时成立，"最大 token 数""上限""limit"之类参数描述不算执行声明；spec 若把 `max_completion_tokens` 改名为 `max_tokens` 发出，还必须有该上限约束推理 token 的证据，否则保持 false；`proven_zero` 只列官方明确说明不计费的状态。其余格无证据即保持保守值（`input = context_window`、`image_input/file_input = unbounded`、`server_tools = unbounded`、`proven_zero = []`），不借用同类 provider 的值。
- 本表不改动设计 §17 矩阵表与 P5 计划 OD-10 行（由协调方汇总）。台账：`tests/test_suite/fixtures/provider_ledger.toml` 各行 `note`。

## 1. 结论总表

列说明：输入上界 / 图片 / 文件 / 工具 schema 四格本 lane 全部维持 spec 现值（`context_window` / `unbounded` / `unbounded` / `context_window`），没有任何 provider 给出可作上界的计数规则，表中不再重复。"spec 改动"列给出本 lane 实际修改的值。

| spec | 协议 | 输出上限参数 / output_cap_enforced / reasoning 计入 | server tool | 流式 usage（文档，仅记录） | proven_zero | count_tokens / 价格来源 | spec 改动 | 证据 |
|---|---|---|---|---|---|---|---|---|
| sambanova | chat, emb | `max_tokens` / **false** / 未声明。有 finish_reason "length" 停止说明 [S2]，但未说明推理计入，且 spec 把 max_completion_tokens 改名为 max_tokens | 文档：内置 web search 不支持 [S2]；spec 维持 unbounded | `stream_options.include_usage` 有文档 [S2]（spec 仍 `none`） | [] | `/messages/count_tokens` 存在，免费性未写；目录价 | 无（头注记证据，矩阵未核实） | S2 |
| sarvam | chat | `max_tokens` / **false** / v1 未声明。有 finish_reason "length" 停止说明 [R2]，推理计入只在 v2 端点写明，spec 改名 max_completion_tokens→max_tokens | 未见 | v1 未写 | [] | 无；目录价 | 无（矩阵未核实） | R2 |
| scaleway | chat（另 audio、rerank 服务） | `max_completion_tokens` / **false**（只有"最大输出 token 数"描述，无停止说明）[W1][W2] / 未明说 | 文档：只支持 function 工具 | `stream_options.include_usage` 有文档（提取） | []（错误页无不计费语义） | 无；目录价 | 无（矩阵未核实） | W1 W2 |
| scx-ai | chat | `max_tokens` / **false**（文档 403 无法访问）/ false | 未核实 | 未核实 | [] | 未核实 | 无（头注记已查来源） | 矩阵未核实 |
| searchapi | search 服务 | 不适用 | — | — | [] | 按成功搜索计费，失败免费但有两类例外计 1 credit [A1] | 无 | A1 |
| searxng | search 服务 | 不适用 | — | — | [] | 自托管，文档无计费 | 无 | — |
| serper | search 服务 | 不适用 | — | — | [] | 定价页 404，计费单元无公开证据 | 无 | — |
| snowflake | chat, msg, emb | chat `max_completion_tokens` / **false**（"Maximum tokens in the response"，无停止说明）；msg `max_tokens` / **false** [K1] | 文档：工具在客户端执行 | `stream_options.include_usage` 支持（spec 已 `stream_options`） | []（390112 为 HTTP 200） | 无；目录价 | **chat 上限参数 max_tokens→max_completion_tokens（缺陷修复）**；enforced 不变 | K1 |
| soniox | audio_transcription 服务 | 不适用 | — | — | [] | "All API costs are calculated based on tokens."（直取）；响应只有 audio_duration_ms | 无 | — |
| stability | images 服务 | 不适用 | — | — | [] | credits，"Each successful request consumes credits."（直取） | 无 | — |
| streamlake | chat | `max_tokens` / **false**（"Maximum Generation Length"，无停止说明）[L1] | 未见 | 示例末块带 usage，无文字说明 | [] | 无；目录价 | **上限参数 max_completion_tokens→max_tokens（文档只列 max_tokens）**；enforced 不变 | L1 |
| synthetic | chat | `max_tokens` / **false**（无停止说明；改名且推理只对 max_completion_tokens 声明）[Y1] | `/v2/search` 独立端点，未声明 | 未写 include_usage | [] | Anthropic `count_tokens` 仅订阅用户；目录价 | 无（矩阵未核实） | Y1 |
| tavily | search 服务 | 不适用 | — | — | [] | 1 / 2 API credits 每请求（直取） | 无 | — |
| tencent | chat, resp, msg, emb（另 images 服务） | chat `max_tokens` / 有"超出后 finish_reason 为 length"[N1]，但未证推理计入且 spec 改名 → **chat 列入 output_cap_unenforced**；msg `max_tokens` / **true**，"达到上限时 stop_reason 为 max_tokens"，思维链计入 [N2] → reasoning_in_cap = true；resp `max_output_tokens` / **true**，上限含推理 token，到上限时 incomplete_details.reason 为 max_output_tokens [N3]（2026-12-31 新增，只对规格列出的 24 个原生型号）；emb 无输出，不适用 | web search 按次计费 → unbounded | chat 的 `stream_options.include_usage` 有文档（提取）；Messages 流式用量：always [N4]（https://www.tencentcloud.com/document/product/1300/82347 ，2026-12-31） | []（错误页无不计费语义） | 无；目录价 | enforced false→true，新增 output_cap_unenforced = ["chat"]，reasoning_in_cap false→true；2026-12-31 新增 responses、embeddings 协议，`[cost_bound]` 不变 | N1 N2 N3 N4 |
| tensormesh | chat, resp | **false**（无 serverless API 文档）| 未核实 | 未核实 | [] | 未核实 | 无（头注记已查来源） | 矩阵未核实 |
| text-completion-codestral | tc（FIM） | `max_tokens` / **false**（无停止说明）[M2] | 无 | 无 `stream_options` [M2] | []（只列 200/422） | 无；目录价 | 无（矩阵未核实） | M2 |
| tinyfish | search 服务 | 不适用 | — | — | [] | Builder 计划每次 $0.005（直取） | 无 | — |
| topaz | images_variation 服务 | 不适用 | — | — | **[400, 401, 402, 403, 404, 409, 412, 413, 415, 422, 425, 429]** [P1] | 按输出百万像素计 credits [P2] | proven_zero [] → 上列 4xx | P1 P2 |
| typesafe | decisions 服务 | 不适用 | — | — | []（错误页无计费说明） | 按输入 token 计价（"Per Billion input tokens."，直取） | 无 | — |
| v0 | chat, tc | 无上限参数 / **false** / — | 未核实 | 未核实 | [] | 未核实 | 无（头注记已查来源） | 矩阵未核实 |
| venice | chat | `max_tokens` / **false**（"control costs"非停止说明；推理只对 max_completion_tokens 声明，spec 改名）[E1] | web search、scraping、X search 另计费 → unbounded [E2] | `stream_options.include_usage` 有文档（提取） | [] | 无；目录价 | 无（矩阵未核实） | E1 E2 |
| vercel_ai_gateway | chat, emb | `max_tokens` / **false**（无停止说明）[G1] | web search 按次计费（提取）→ unbounded | 未写 | []（[G2] 未点名状态码，未改） | 无；目录价 | 无（矩阵未核实） | G1 G2 |
| volcengine | chat, resp, emb（另 video 服务） | chat `max_tokens`：有 finish_reason length 说明，但多数模型不含思维链 [V1]，spec 改名 → **false**；resp `max_output_tokens` 含思维链 [V2]，无停止说明 → **false** | 联网插件按次计费 → unbounded | `stream_options.include_usage`（spec 已声明） | [] | `messages/count_tokens` 存在，免费性未写；目录价 | 无（矩阵未核实） | V1 V2 |
| voyage | emb（另 rerank 服务） | 不适用 | — | — | []（错误页无计费说明） | 按 token 计价，usage.total_tokens | 无 | — |
| wandb | chat, tc | chat `max_tokens` / **false**（"upper bound"非停止说明；推理只对 max_completion_tokens 声明，spec 改名）[B1]；tc：API 参考无该端点 [B2] | 未见 | 文档写末块总带 usage（提取，spec 仍 `none`） | [] | 无；目录价 | 无（矩阵未核实） | B1 B2 |
| xiaomi_mimo | chat | `max_completion_tokens` / **true**（finish_reason "length if the maximum number of tokens specified in the request was reached"）/ **是**（"including visible output tokens and reasoning tokens"）[X1] | web search 按次计费 → unbounded | 未写 include_usage | [] | 无；目录价 | **上限参数 max_tokens→max_completion_tokens（文档 chat schema 无 max_tokens）**；enforced、reasoning_in_cap false→true | X1 | https://mimo.mi.com/llms-full.txt | chat：max_completion_tokens "An upper bound for the number of tokens that can be generated for a completion, including visible output tokens and reasoning tokens."；finish_reason："length if the maximum number of tokens specified in the request was reached"（stop、length 为行内代码）；深度思考："`max_completion_tokens` limits the total length of thinking content and the final answer." | 直取 |
| xinference | chat（另 images 服务） | `max_tokens` / **false**（字段描述，无停止说明；执行由推理引擎决定）[I1] | 无（自托管） | `stream_options.include_usage`（spec 已声明） | [] | 自托管，deployment 覆盖价 | 无（矩阵未核实） | I1 |
| you_com | search 服务 | 不适用 | — | — | []（"whatever it returns" 均计费） | 每次调用计费（直取） | 无 | — |
| zai | chat | `max_tokens` / **false**（"limit"与"may be truncated"非执行声明；推理未声明且 spec 改名）[Z1][Z2] | web search $0.01 / 次 → unbounded | 文档：usage 只在末块（提取），无 stream_options | []（错误页无不计费语义） | `/paas/v4/tokenizer` 存在，免费性未写；目录价 | 无（矩阵未核实） | Z1 Z2 |
| zerogpu | chat, resp | **false**（chat schema 只有 model、messages、metadata；品牌已迁 herogpu）| 未核实 | 未核实 | [] | 未核实 | 无（头注记已查来源） | 矩阵未核实 |
| byteplus | chat, resp, msg（另 video 服务） | chat `max_completion_tokens`、resp `max_output_tokens`：官方写明含思维链且到达即停 [BP1][BP2] → **true**，reasoning 计入；msg `max_tokens`：写明含思维链，未写到达后的停止原因 [BP3] → **false**（output_cap_unenforced） | 未核实 → unbounded | chat `stream_options.include_usage`（spec 已声明）；Messages 流式用量：always [BP4]（https://ai.byteplus.com/ark/region:ap-southeast-1/docs/messages-api ，2026-12-31） | [] | 目录价 | 新增 spec | BP1 BP2 BP3 BP4 |

## 2. 证据摘录（逐字）

| id | URL | 原文摘录 | 方式 |
|---|---|---|---|
| S2 | https://docs.sambanova.ai/docs/api-reference/chat-completions/create-chat-based-completion.md | max_tokens："The maximum number of tokens that can be generated in the chat completion.  The total length of input tokens and generated tokens is limited by  the model's context length."；finish_reason："`length` if the maximum number of tokens specified in the request was reached" | 直取 |
| R2 | https://docs.sarvam.ai/api-reference/chat/chat-completions-v1.md | "`max_tokens` (integer, optional, nullable, default: 2048) — The maximum number of tokens that can be generated in the chat completion."；finish_reason："`length` if the maximum number of tokens specified in the request was reached" | 直取 |
| W1 | https://www.scaleway.com/en/developers/api/generative-apis/v1/schema.yml | MaxOutputTokens："Maximum number of output tokens that can be generated for a `completion`. Different [default maximum values](https://www.scaleway.com/en/docs/generative-apis/reference-content/supported-models/) are enforced for each model, to avoid edge cases where tokens are generated indefinitely. These values are not enforced in [Managed Infe…" | 直取 |
| W2 | https://raw.githubusercontent.com/scaleway/docs-content/main/pages/generative-apis/model-capabilities/query-language-models.mdx | "**`max_completion_tokens`**: The maximum number of tokens (words or parts of words) in the generated output." | 直取 |
| K1 | https://docs.snowflake.com/en/user-guide/snowflake-cortex/cortex-rest-api.md | "`max_completion_tokens` \| integer \| 4096 \| Maximum tokens in the response. Theoretical maximum is 131,072; each model has its own output limit."；"`max_tokens` is deprecated. Use `max_completion_tokens` instead."；兼容表 `max_tokens` 行三列均为 "Error (deprecated)"；Messages："`max_tokens` \| integer \| The maximum number of tokens to generate."；Responses："Maximum tokens in the response, including reasoning tokens." | 直取 |
| L1 | https://www.streamlake.ai/document/DOC/mj9z6fh8lxn87i86jrp | "\| max_tokens \| integer \| No \| Maximum Generation Length \|" | 直取 |
| Y1 | https://dev.synthetic.new/docs/openai/chat-completions | max_tokens："Maximum number of tokens to generate"；max_completion_tokens："Maximum tokens for completion (including reasoning tokens)" | 直取 |
| N1 | https://cloud.tencent.com/document/product/1823/135872 | max_tokens："单次响应最大输出 Token 数。超出后 finish_reason 为 \"length\""（finish_reason、"length" 为页面行内代码）；"思考模式下推理 Token 会计入"（completion_tokens） | 直取 |
| N2 | https://cloud.tencent.com/document/product/1823/135874 | max_tokens："模型单次输出的最大 Token 数上限。不同模型有各自上限；思维链消耗的 Token 计入此限制，因此开启 thinking 时须大于 budget_tokens。达到上限时 stop_reason 为 \"max_tokens\""（budget_tokens、stop_reason、"max_tokens" 为行内代码） | 直取 |
| N3 | https://www.tencentcloud.com/document/product/1300/82346 （2026-12-31） | max_output_tokens："…including visible output tokens and reasoning tokens."、"Reasoning tokens from the reasoning model are also counted toward this limit."；incomplete_details："The `reason` field can be "max_output_tokens" or "content_filter""。页面没有逐字写到上限时 status 的取值 | WebFetch 取得，引文另经逐字核对（2026-12-31） |
| N4 | https://www.tencentcloud.com/document/product/1300/82347 （2026-12-31） | Messages 流式用量："In streaming responses, the `message_start` event provides the initial `input_tokens` and cache tokens."、"The `message_delta` event provides the final `output_tokens`."。页面没有流式用量的 JSON 示例 | WebFetch 取得，引文另经逐字核对（2026-12-31） |
| M2 | https://docs.mistral.ai/openapi.yaml（FIMCompletionRequest） | "The maximum number of tokens to generate in the completion. The token count of your prompt plus `max_tokens` cannot exceed the model's context length." | 直取 |
| P1 | https://developer.topazlabs.com/getting-started/errors.md | "Requests rejected synchronously with a `4xx` are never charged."；页面列出 400、401、402、403、404、409、412、413、415、422、425、429 | 直取 |
| P2 | https://developer.topazlabs.com/getting-started/model-pricing/image-models.md | "Image jobs are priced by **output megapixels**." | 直取 |
| E1 | https://docs.venice.ai/api-reference/endpoint/chat/completions.md | max_tokens："The maximum number of tokens that can be generated in the chat completion. This value can be used to control costs for text generated via API. Values of 0 or less are ignored and the model will use its default maximum. This value is now deprecated in favor of max_completion_tokens."；max_completion_tokens："An upper bound for the number of tokens that can be generated for a completion, including visible output tokens and reasoning tokens." | 直取 |
| E2 | https://docs.venice.ai/pricing.md | "Web search, web scraping and X search are billed on top of the model's token price." | 直取 |
| G1 | https://vercel.com/docs/ai-gateway/sdks-and-apis/openai-chat-completions/chat-completions.md | "`max_tokens` (integer): Maximum number of tokens to generate" | 直取 |
| G2 | https://vercel.com/docs/ai-gateway/pricing.md | "AI Gateway doesn't charge requests that fail, for example because of a provider error or rate limit." | 直取 |
| V1 | https://docs.volcengine.com/docs/82379/1298454 | max_tokens："模型回答最大长度（单位 token）。取值范围各个模型不同"；"max_tokens 控制模型回答长度，不包含思维链内容，模型回答 = 模型输出 - 模型思维链（如有）"；finish_reason："length：模型输出因达到模型输出限制而被截断，有以下原因： *触发 max_tokens 限制（回答内容的长度限制）。 *触发 max_completion_tokens 限制（思维链内容 + 回答内容的长度限制）。" | 直取 |
| V2 | https://docs.volcengine.com/docs/ark/create-model-responses-api | max_output_tokens："控制模型本次响应输出的最大长度（单位 token），包含模型回答与思维链内容。" | 直取 |
| B1 | https://docs.coreweave.com/products/inference/serverless/api-reference/chat-completions | max_tokens："Sets a positive upper bound on generated tokens. Accepted for compatibility with older OpenAI clients."；max_completion_tokens："Sets a positive upper bound on generated tokens, including visible output and reasoning tokens." | 提取（WebFetch，本 lane 亲取） |
| B2 | https://docs.coreweave.com/products/inference/serverless/api-reference.md | 方法清单只有 "Chat Completions" 与 "List Models"（无 text completions） | 直取 |
| X1 | https://mimo.mi.com/llms-full.txt | chat："An upper bound for the number of tokens that can be generated for a completion, including visible output tokens and reasoning tokens."；深度思考："`max_completion_tokens` limits the total length of thinking content and the final answer." | 直取 |
| I1 | https://raw.githubusercontent.com/xorbitsai/inference/main/xinference/fields.py；…/xinference/api/restful_api.py | `max_tokens_field = Field(default=None, ge=1, description="The maximum number of tokens to generate.")`；`if body.max_completion_tokens is not None: kwargs["max_tokens"] = body.max_completion_tokens` | 直取 |
| Z1 | https://docs.z.ai/api-reference/llm/chat-completion.md | max_tokens："The maximum number of tokens for model output. All models support a maximum output length of 128K."（minimum: 1） | 直取 |
| Z2 | https://docs.z.ai/guides/overview/concept-param.md | "`max_tokens` is used to limit the maximum number of tokens the model can generate in a single call." | 直取 |
| A1 | https://www.searchapi.io/pricing | "We only charge for successful searches, so failed requests are free." | 直取 |
| BP1 | https://ai.byteplus.com/ark/region:ap-southeast-1/docs/chat-api | max_completion_tokens："Controls the maximum length of the model's output (including the length of the model's answer and model chain-of-thought content, unit: token)."；finish_reason："`length`: The model output is truncated because it reaches the model output limit, for the following reasons:"、"The `max_completion_tokens` limit is triggered (length limit of chain-of-thought content + answer content)." | 直取 |
| BP2 | https://ai.byteplus.com/ark/region:ap-southeast-1/docs/create-model-responses-api | max_output_tokens："Controls the maximum length of the model output for this response (in tokens), including the model answer and chain-of-thought content."；output.status："`incomplete`: The message was not fully generated (for example, because the `max_output_tokens` limit was reached)." | 直取 |
| BP3 | https://ai.byteplus.com/ark/region:ap-southeast-1/docs/messages-api | max_tokens："Controls the maximum length of the model output for this response (in tokens), including the model answer and chain-of-thought content."；页面的 stop_reason 字段没有写到达 max_tokens 时的取值 | 直取 |
| BP4 | https://ai.byteplus.com/ark/region:ap-southeast-1/docs/messages-api （2026-12-31） | Messages 流式用量：`MessagesResponseStreamMessageStart.message.usage` 为 "Usage statistics for the current message."，`MessagesResponseStreamMessageDelta.usage` 为 "Usage information for the current delta."；页面的流式示例里两个事件都带 usage | 直取 |

服务类其他直取摘录：tavily（https://docs.tavily.com/documentation/api-credits.md）"Each request costs **1 API credit**." / "Each request costs **2 API credits**."；you_com（https://you.com/pricing）"One request to an endpoint is one billable call, whatever it returns."，（https://you.com/docs/search/overview）"Each call is billed once, for up to 100 results."；stability（https://docs.stability.ai/pricing.md）"API usage is based on credits. 1 credit = $0.01."，（https://docs.stability.ai/api-reference/index.md）"Each successful request consumes credits."；soniox（https://soniox.com/pricing）"All API costs are calculated based on tokens."；tinyfish（https://docs.tinyfish.ai/search-api/reference）"On the Builder plan, each query costs $0.005."；typesafe（https://typesafe.ai/）"Per Billion input tokens."；venice / zai 的 server tool 价格见 E2、https://docs.z.ai/guides/overview/pricing.md（"Web Search \| $0.01 / use"）。

## 3. 已查无证据的来源（"矩阵未核实"）

| spec | 已查来源（2026-12-11） | 结论 |
|---|---|---|
| scx-ai | https://platform.scx.ai/docs、/docs/guides/openai-compatibility、/llms.txt、/openapi.json（均 403 Cloudflare）；https://api.scx.ai/v1/models（只给各模型 max_tokens 的 min/max，无描述）；https://docs.scx.ai/（连接失败） | 无公开证据，false |
| tensormesh | https://docs.tensormesh.ai（含 llms.txt、sitemap.xml，只有自托管 KV cache 平台）；https://docs.tensormesh.ai/api-reference/introduction（404）；https://serverless.tensormesh.ai（401） | 无公开证据，false |
| v0 | https://v0.app/docs/api/model（404）；https://v0.app/docs/api/model/chat-completions（404）；https://v0.app/docs/v0-model-api（无上限字段）；https://v0.app/docs/llms.txt | 无公开证据；spec 不声明上限参数，false |
| zerogpu | https://zerogpu.ai/（301 至 herogpu.com）；https://docs.herogpu.com/api-reference/chat-completions.md（请求 schema 只有 model、messages、metadata）；https://docs.herogpu.com/api-reference/responses.md；https://docs.herogpu.com/docs/text-generation.md（只有示例） | 无可作依据的参数定义，false |
| serper | https://serper.dev/（无单位与价格）；https://serper.dev/pricing（404） | 计费单元无公开证据（服务类，输出上限不适用） |

## 4. 发现与未改动的格（交协调方）

1. **snowflake 缺陷（已修复）**：spec 的 chat 上限参数发送 `max_tokens`，而 K1 兼容表对所有模型族标 `max_tokens` 为 "Error (deprecated)"。根因：原 spec 只读到页面摘要（头注原文"The page names no output cap parameter, max_tokens is used and unverified"），没有读兼容表。改为发送 `max_completion_tokens`，用例 `infra_providers::p5_c1::snowflake_posts_the_openai_form_under_the_account_base_with_a_bearer_token_and_no_token_type` 改断言发送名（修复前失败）。
2. **streamlake、xiaomi_mimo 上限参数名**：原值取自参考实现，与厂商文档的唯一参数名不一致（L1 只列 `max_tokens`；X1 的 chat schema 只有 `max_completion_tokens`），按文档更正发送名；streamlake 仍无执行声明，保持 false。通用用例 `the_output_cap_is_sent_under_the_name_the_spec_declares_whichever_name_the_client_used` 按 spec 取名，随之覆盖。
3. **流式 usage 格未改**（本 lane 只改费用上界）：sambanova、tencent（chat）、venice 文档有 `stream_options.include_usage`，wandb 文档写末块总带 usage，zai 写 usage 只在末块，这些 spec 仍为 `stream_usage = "none"`（按估算结算，失败关闭方向）。是否改为 `stream_options`/`always` 需另行裁定并补录制用例。
4. **proven_zero**：topaz 已按 P1 写入同步 4xx；vercel_ai_gateway 的 G2 只说"provider error or rate limit"不收费，但同页说被安全拦截的响应仍可计费，未改，留待裁定是否写入 429。
5. **server_tools**：sambanova（内置 web search 不支持）、scaleway（只支持 function 工具）、snowflake（工具客户端执行）文档支持 `server_tools = "none"`，未改（只影响带存储引用的 Responses 请求，这三份没有 Responses），保持保守值。
6. **按收紧后的标准未翻 true 的 provider**：sambanova、sarvam、volcengine（chat）有 finish_reason "length" 的停止说明，但 spec 把 `max_completion_tokens` 改名为 `max_tokens` 发出且文档未证明该上限约束推理 token；若协调方接受"改发 `max_completion_tokens`"或"拒绝推理行为未知的模型"的方案，这三份可再评估。zai 只有"may be truncated"，不作执行声明。
7. **topaz 的 proven_zero**：P1 原文是"同步拒绝的 4xx 从不计费"，覆盖页面所列全部 4xx，属于明确的不计费声明，因此保留；若协调方要求逐码点名，可收窄为 400（页面对 400 另写 "Nothing is processed or charged"，提取，未直取）。
