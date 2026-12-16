# ADR 034: SAML 验签改走纯 Rust（`bergshamra` 加网关自有协议层），V1 不支持加密断言

Supersedes: adr_009（SAML 库选择：`samael` 加 `xmlsec` feature）

Status: Accepted **[用户决定]**（2026-11-03，项目负责人：Linux 部署不带系统 C 库）；评估由只读调研完成，评估报告 `.superpowers/sdd/2026-11-02-rust-rewrite-p6-identity-sso-license/saml-pure-rust-evaluation.md`（2026-11-03，下称"评估报告"）

## Context

无设计编号。设计 §8.21.4（SAML 2.0 库选择）、§15（风险行"SAML 依赖 libxml2、xmlsec1、OpenSSL 等 C 库"）、§14（ADR 清单）。消费者：P6 Task 21（`infra-identity` 的 SAML 部分）。尚无代码实现本 ADR。

`adr_009` 选择 `samael` 加 `xmlsec` feature，代价是构建与运行镜像都要带 libxml2、xmlsec1、OpenSSL 的系统包，并把它们纳入 CVE 监控。项目负责人决定推翻这一点，理由有两条。第一，Linux 部署不想携带这些系统库（镜像、基础镜像选择、静态链接与发行版升级节奏都被它们绑定）。第二，C 库位于认证路径上，每一份 libxml2 或 xmlsec1 的漏洞公告都会变成网关的响应成本，`adr_009` 自己也记录了 xmlsec1 1.2.3x 与 `samael` 不兼容的 issue #82，说明系统库版本本身就是故障面。

`adr_009` 当时拒绝纯 Rust 方案的依据是"设计早先判断没有成熟的 exc-c14n 与 XML-DSig 实现"，并且声明"本 ADR 没有重新调研纯 Rust crate"。评估报告补上了这次调研，下面的事实表是本 ADR 的依据。

### 评估事实

所有事实日期为 2026-11-03。验证状态：**实测** = 评估报告作者在本次评估中实际运行取得；**自述未复跑** = 项目 README 或文档自述，没有复跑；**源码阅读未实测** = 读源码得出，没有运行证明。

| 项 | 事实 | 验证状态 |
|---|---|---|
| 依赖图无 C 库 | `bergshamra` 默认树 211 个 crate，无 openssl、ring、aws-lc、libxml、xmlsec。`-sys` 只有 `cryptoki-sys`（在默认 `pkcs11` 特性里，纯 dlopen，关闭后消失）；`cc` 只被 `iana-time-zone-haiku`（Haiku OS 目标）引用 | 实测（`cargo tree`、`Cargo.lock`） |
| 无需 C 编译器 | 由 `Cargo.lock` 中没有会编译 C 的 crate 推断 | 推断，未在无 C 编译器环境实测 |
| musl、aarch64-linux 构建 | 本机只有 `aarch64-apple-darwin` target | **未验证** |
| xmlsec1 互操作（样本） | xmlsec1 签发的 `multi_saml_response_signed_2.xml`（Response 与 Assertion 双签，RSA-SHA256，exc-c14n）验签通过；ECDSA 样本通过 | 实测，单向互操作，不等于差分测试 |
| 项目自述的互操作套件 | xmlsec 互操作套件 1147 通过、0 失败、4 跳过；DSig 447、Enc 700 通过 | 自述未复跑 |
| `DsigContext::new()` 默认值 | `trusted_keys_only=true`、`strict_verification=true`、`require_reference_digests=true` | 实测 |
| 重复 ID | 在建 ID 表时 `DOC_ERR`，4 个样本全部拒绝 | 实测 |
| KeyInfo 自带证书、HMAC 算法混淆 | 预置错误证书而 KeyInfo 带正确证书：`new()` 下 INVALID（`new_permissive()` 下 VALID）。HMAC-SHA256 以预置 RSA 公钥 DER 作密钥：INVALID | 实测 |
| DoS 类（uppsala 0.12.0 默认解析器） | billion laughs、ruby-saml `attackxee.xml`、二次膨胀、外部实体 `file:///etc/passwd`、深度 200 均被拒绝 | 实测 |
| DOCTYPE | 默认 `Parser::new()` 接受外部 DTD 声明与参数实体语法（未观察到网络请求）；`with_forbid_dtd(true)` 全部拒绝。`bergshamra_dsig::verify(&str)` 内部用 `uppsala::parse` 默认解析器，无法关闭 | 实测 |
| 属性数无上限 | 10 万个属性的文档解析耗时 16.6 秒；40 MB 平铺文档 0.43 秒 | 实测，只有两个数据点，没有缩放曲线 |
| XSW 变体 | XSW1/2/3/4/6/7、`ancestor_attack`、`object_attack` 库返回 VALID，朴素消费者（取第一个 Assertion 的第一个文本节点）会读到攻击者的 NameID；按节点身份取用得到原值。XSW5/8 与重复 ID 被 `DOC_ERR` 拦截 | 实测；XSW1–8 是评估报告作者按 Somorovsky 等 2012 论文的结构意图重构的样本，不是原始 payload，个别变体结论可能因字节差异而不同 |
| 没有 reduce 机制 | 库只给 `VerifiedReference.resolved_node`，没有等价于 `samael` `reduce_xml_to_signed` 的剪枝 | 实测加源码阅读 |
| `strict_verification` 的作用 | python3-saml 的 `signature_wrapping_attack2.xml`：`new()` 下 INVALID，关闭 strict 或 `new_permissive()` 下 VALID | 实测 |
| SHA-1 | 自生成的 RSA-SHA1 签名与 SHA-1 摘要在 A 构建（关闭 `legacy-algorithms`）与 B 构建下均 VALID，xmlsec1 签发的 ECDSA 加 SHA-1 摘要样本也 VALID，无法用特性关闭 | 实测 |
| `legacy-algorithms` | 默认特性包含它；开启时 MD5、RSA-1024 + SHA-256 均 VALID；关闭后 MD5 不支持、RSA < 2048 位在签名阶段被拒（`kryptering/src/key.rs:848-868`） | 实测 |
| 注释注入 | NameID `admin@acme.example<!---->.evil.example`：签名 VALID，`element_text()` 只返回 `admin@acme.example`，完整文本为 `admin@acme.example.evil.example`。注释节点被保留，所以包装层可以防 | 实测 |
| Reference 相对路径 URI | `verify.rs` 的 `resolve_reference_uri` 对非 `#id` 的相对路径读 `base_dir` 或进程 cwd 下的文件，发生在签名值校验之前 | 源码阅读未实测 |
| XSLT/XPath 变换 | 在验签前执行 | 源码阅读未实测（`xpath_transform.xml` 与 `xpointer_attack_signed.xml` 实测被 INVALID 拒绝，但那不能证明验签前的执行风险） |
| RUSTSEC-2023-0071（Marvin） | 公告 `patched = []`，"Still affected as of 2026-09-12: rsa 0.9.10 and rsa 0.10.0-rc.18"。依赖树内 `bergshamra-keys` 用 rsa 0.9.10，`kryptering 0.7.0` 钉死 `rsa =0.10.0-rc.19`（预发布，exact pin），两者都受影响，我们无法自行换版本。只验签用公钥，不受影响；用 SP 私钥解密受影响 | 公告对照加源码阅读；Marvin 的实际可利用性与 RSA-OAEP 解密路径**未实测** |
| 其余 RustSec | 推荐树内只命中 RUSTSEC-2023-0071，其余依赖在已修复版本内。`cargo audit` 解析最新 advisory-db 失败（CVSS 4.0），结论来自按 crate 名与版本区间的静态对照，不代表代码路径被触达 | 静态版本对照 |
| 项目健康度 | `bergshamra` 创建于 2026-02-22，`uppsala` 2026-02-21，`kryptering` 2026-04-02，同一作者（`bergshamra` 约 161 次提交几乎全是 kushaldas）。加固 PR #27（限制 XSLT 工作量、算法降级、Reference 与 Transform 数量、内联 RSA 密钥长度）自 2026-07-20 未合并。无 SECURITY.md（API 404），无 security advisory，无公开披露流程。有每周 `cargo audit --deny warnings` 的 CI，`uppsala` 有 12 个 libFuzzer 目标 | 实测（GitHub API、crates.io API）；下载量 161,863（`bergshamra`）的构成未核实 |
| MSRV 与许可证 | MSRV 1.88，edition 2021；BSD-2-Clause，传递依赖 MIT/Apache-2.0/BSD/Unlicense | 实测（`cargo deny list`） |
| 官方向量 | `test-data/` 含 merlin、phaos、aleksey、xmldsig11-interop 等共 7.7 MB；Rust 测试约 267 个单元加 30 个集成。**没有专门的 SAML XSW 向量集** | 实测（文件存在）；通过率为自述未复跑 |
| 其余候选的攻击样本 | `saml-rs`、`risaml`、`nornir-auth-saml`、`saml` 的防御检查来自读源码与关键字统计，**没有跑任何攻击样本** | 源码阅读未实测 |

**公告复审 2026-12-06（[用户裁定 2026-12-06：ruling 75]，对照本地 advisory-db 与 crates.io 索引，未运行 cargo）。** ① RUSTSEC-2023-0071 现标 `patched = [">= 0.10.0"]`，rsa 0.10.0 于 2026-11-08 发布；kryptering 0.8.0（2026-12-03）改为依赖 rsa ^0.10，但 bergshamra 0.11.1 仍钉 kryptering =0.7.0（rsa =0.10.0-rc.19），bergshamra-keys 仍用 rsa 0.9.10，所以上表"我们无法自行换版本"的结论不变，豁免续期到 2027-01-15。复审发现 `util/jws.rs::sign_compact` 的 RS256 签名走未盲化的 `Signer::try_sign`（网关 token、MCP jwt_signer、private_key_jwt、sandbox token），已改为 `RandomizedSigner::try_sign_with_rng`；工作区唯一的 RSA 解密是 sandbox runner 打开的 OAEP 密钥信封，只在验过网关签发的调用 token 之后执行。下文"重新启用的条件"的前半（rsa 发布修复版）已满足，后半（bergshamra 跟进 kryptering 0.8）尚未满足，加密断言继续拒绝。② RUSTSEC-2026-0387（crypto-bigint 0.5.5，经 p256 0.13）续期到 2027-01-15：p256 0.14.0 已是稳定版，剩余暴露由我们把 util、infra-cloud-auth、test-suite 升到 p256 0.14 消除，不再受外部阻塞。③ hickory 已升到 0.26.4；`im` 系公告的忽略理由与替换任务见 deny.toml 与 P6 计划 Task 34。

**未结供应链欠账（[协调方按推荐裁定 2026-12-06：ruling 101]）。** `kryptering 0.7.0`（由 `bergshamra =0.11.1` 精确钉入）又精确钉死预发布版 `rsa =0.10.0-rc.19`，与"只用正式稳定版依赖"的规则冲突，且该预发布版受 RUSTSEC-2023-0071 影响；deny.toml `[bans].skip` 中的 `rsa@0.10.0-rc.19` 与 `crypto-bigint@0.7.10` 两条即为此。我们无法在不改引擎的前提下移除它。跟进：bergshamra 发布基于 `kryptering 0.8`（依赖 rsa ^0.10，正式版 0.10.0 已于 2026-11-08 发布）的版本后，升级 bergshamra 并重新 vendor，删除这两条 skip，同时把 util、infra-identity、infra-cloud-auth、test-suite 升到 rsa 0.10 并移除 RUSTSEC-2023-0071 豁免；在此之前每次豁免复审（下次 2027-01-15）核对 bergshamra 是否已发布。替代路径：若到复审日上游仍未跟进，评估在 vendor 副本中把 kryptering 换成 0.8（需要新 ADR）。

**2026-12-06 预发布依赖的限期例外（[协调方按推荐裁定 2026-12-06：ruling 109]）。** `rsa 0.10.0-rc.19` 是预发布版，与全局规则"只用正式稳定版依赖"冲突，现作为有日期的例外保留：来源是 `kryptering 0.7.0` 的精确钉死，经 `bergshamra =0.11.1` 引入，我们不改引擎就无法移除。复审日期 2027-01-15；移除条件是 bergshamra 发布改用 `kryptering 0.8`（依赖 rsa ^0.10）的版本，届时升级 bergshamra、删除 deny.toml `[bans].skip` 中 `rsa@0.10.0-rc.19` 与 `crypto-bigint@0.7.10` 两条，任务见 P6 计划 Task 35。该例外已报告用户，用户可否决；否决时的退路是更换 SAML XML 签名引擎（需要新 ADR）。

**预发布 rsa 移除（[协调方按推荐裁定 2026-12-07：ruling 172]，全局规则 16，P6 计划 Task 35）。** 上文"等 bergshamra 改用 kryptering 0.8"的前提已过时：crates.io API（2026-12-07 读取，未运行 cargo）显示 `bergshamra-*` 0.11.2（2026-11-09）依赖 `kryptering ^0.7.0` 与 `uppsala ^0.12.1`，`kryptering 0.7.1`（2026-11-09）把 `rsa =0.10.0-rc.19` 改为 `rsa ^0.10`（正式版 0.10.0，修复 RUSTSEC-2023-0071）并要求 `crypto-bigint ^0.7.11`（正式版）。因此升到 bergshamra `=0.11.2`、`uppsala =0.12.1`、vendor 的 kryptering 0.7.1 即可移除预发布 rsa 与 crypto-bigint 0.7.10，不需要 kryptering 0.8 与新 ADR。选 0.11.2 而不选 0.12.x 的理由：0.11.2 的 `bergshamra-*` `src/` 与 0.11.1 逐字节相同（只改了 `Cargo.toml` 依赖：base64 0.23、pem-rfc7468 1、num-bigint-dig 0.9、tsp-ltv 0.6.1），本 ADR 第一、二节的包装层条件与攻击样本结论原样成立，SAML 调用点无需改动；kryptering 0.7.1 只把内部类型改名到 rsa 0.10 的 `PrivateKey`/`PublicKey` 与 `bit_width`，RSA 最小 2048 位检查不变；uppsala 0.12.1 只改 XSLT 属性命名空间（SAML 预检拒绝一切 XSLT 变换，不触达）。0.12.x 把 `bergshamra-keys` 换到 rsa 0.10、ed25519-dalek 3、tsp-ltv 0.7，API 面更大，留作 RUSTSEC-2023-0071 的后续（届时 bergshamra-keys 与我们自己的 crate 一起离开 rsa 0.9）。vendor 目录按 crates.io 发布包原样替换（与 `cargo vendor` 结果一致，未改动任何文件）。deny.toml `[bans].skip` 的 `rsa@0.10.0-rc.19` 与 `crypto-bigint@0.7.10` 两条删除；RUSTSEC-2023-0071 豁免仍保留（rsa 0.9.10 经 bergshamra-keys 0.11.2、sqlx-mysql 与我们自己的 crate 留在树内），理由已更新。ruling 109 的限期例外随之结束。仍在树内的其他预发布依赖（`ed448-goldilocks 0.14.0-pre.15`、`x448 0.14.0-pre.12`、`slh-dsa 0.2.0-rc.5`，经 kryptering 与 bergshamra-keys 的 `rustcrypto` 特性；kryptering 0.8.0 仍精确钉它们）不在本裁定内，另行裁定。验证（编译槽）：`Cargo.lock` 重新生成后只剩 rsa 0.9.10 与 0.10.0、crypto-bigint 0.5.5 与 0.7.11；`workspace::the_lock_file_holds_no_pre_release_outside_the_dated_exceptions`、`workspace::the_saml_stack_is_pinned_vendored_and_free_of_c_libraries`、SAML 与 JWS 用例与 `cargo deny check bans advisories` 通过后，Task 35 才勾选。

**其余预发布依赖能否靠收窄特性移除（[协调方按推荐裁定 2026-12-07：ruling 181]，只读核对，未运行 cargo）。** 结论：不能。① `kryptering` 的 `rustcrypto` 特性（0.7.0、0.7.1、0.8.0 相同，crates.io API 读取）无条件启用 `dep:ed448-goldilocks`（`=0.14.0-pre.15`）、`dep:x448`（`=0.14.0-pre.12`）与 `dep:slh-dsa`（`^0.2.0-rc.5`），另一后端 `aws-lc` 是 C 库，违反本 ADR"无系统 C 库"的决定；`post-quantum`、`legacy` 是空特性，不控制这些依赖。② `bergshamra-keys` 的 `rustcrypto` 特性（0.11.2 与 0.12.x 相同）同样直接启用 `dep:slh-dsa`，并转启 `kryptering/rustcrypto`、`bergshamra-crypto/rustcrypto`、`bergshamra-pkcs12/rustcrypto`、`tsp-ltv/rustcrypto`；`bergshamra-dsig` 必须有 `rustcrypto` 或 `aws-lc` 之一才有验签后端。所以我们只开 `rustcrypto` 已是最窄的组合，仍会带入这三个预发布 crate；它们都不在 SAML 验签路径上（只用 RSA 与 ECDSA P-256/P-384 公钥，§8.21.4），但编进了构建。可选做法（由用户裁定全局规则 16 的例外，本车道不自行加例外）：(a) 有日期的例外，同 ruling 109 的形式；(b) 在 vendor 副本里把这三个依赖改为可选特性（改第三方源码，需新 ADR，且每次升级都要重做）；(c) 向上游提 issue/PR 拆分特性，期间按 (a)；(d) 换 SAML 引擎（新 ADR）。推荐 (c) 加 (a)。

**全局规则 16 的限期例外（[用户决定 2026-12-07：ruling 191]，采纳上段做法 (a)）。** 例外只覆盖三个确切版本：`ed448-goldilocks 0.14.0-pre.15`、`x448 0.14.0-pre.12`、`slh-dsa 0.2.0-rc.5`，到期日 2027-03-31。登记在 deny.toml `[bans].skip`（每条带理由与 "Review by 2027-03-31"），并由 `workspace::the_lock_file_holds_no_pre_release_outside_the_dated_exceptions` 机械执行：`Cargo.lock` 中任何其他预发布版本都失败，到期日之后这三个也失败。kryptering 上游 issue 已提交：https://github.com/kushaldas/kryptering/issues/23（拆分 `rustcrypto` 特性，使 Ed448/X448 与 SLH-DSA 成为可选）；上游合入并发布后升级并删除例外。`antlr4rust 0.3.0-rc2`（经 cel-parser 0.10.1）不在本例外内，由 cel 迁移车道移除；迁移合入前该测试在本分支会因它失败。

**预发布 Ed448/X448/SLH-DSA 移出依赖图（[协调方按推荐裁定 2026-12-08：ruling 230]，全局规则 16）。** ruling 181 的结论"不能靠收窄特性移除"只对未修改的发布包成立；本裁定采用该段做法 (b)：在 vendor 副本里把三个预发布 crate 从 `rustcrypto` 特性移到各自的非默认特性，SAML 验签用到的 RSA 与 ECDSA P-256/P-384 不受影响（设计 §8.21.4 的算法表从未允许 Ed448、X448、SLH-DSA，`guard.rs` 的允许表也没有它们）。改动（第三方源码补丁，升级 vendor 副本时必须重做或确认上游 issue #23 已合入）：① `vendor/kryptering/Cargo.toml`：`rustcrypto` 不再含 `dep:ed448-goldilocks`、`dep:x448`、`dep:slh-dsa`；新增 `ed448 = ["dep:ed448-goldilocks"]`、`x448 = ["dep:x448"]`、`slh-dsa = ["post-quantum", "dep:slh-dsa"]`；`default` 加 `ed448`、`x448`（保持上游默认构建的行为；上游默认本来就不开 `post-quantum`，所以不加 `slh-dsa`）。没有用 `post-quantum` 直接带入这些 crate，是为了守住上游"AWS-LC 构建不经 PQ/legacy 开关带入 RustCrypto 实现"的约束。② kryptering 源码：公开枚举（`SignatureAlgorithm::Ed448`、`KeyAlgorithm::Ed448/X448`、`Operation::X448Agreement`、`SlhDsaVariant`、`CompositeMlDsaVariant::MlDsa87Ed448`）不动，未注册表里的 bergshamra-crypto 0.11.2 仍按原样引用它们；`backend.rs` 的 `rustcrypto_supports` 在对应特性关闭时把 Ed448（含复合 ML-DSA-87-Ed448）、X448、SLH-DSA 的导入/导出/签名/验签/协商判为不支持，调用在 `require_supported` 处得到 `UnsupportedAlgorithm`；直接用到这三个 crate 的代码（`key.rs` 的 `RustCryptoKey::Ed448` 变体及其各处分支、`software/sign.rs` 的 Ed448 签名验签与 SLH-DSA 分派/导入校验、`software/keyagreement.rs` 的 `ecdh_x448`、`software/composite.rs` 的 Ed448 分支）按特性 `#[cfg]`，关闭时由同名的不支持实现补齐分派，测试按同一特性开关。③ `vendor/bergshamra-keys`：`rustcrypto` 不再含 `dep:slh-dsa`，新增 `slh-dsa = ["post-quantum", "dep:slh-dsa", "kryptering/slh-dsa"]` 并加入 `default`；`loader.rs` 的 SLH-DSA 私钥/公钥识别按该特性编译。④ `vendor/bergshamra-dsig`：新增同名 `slh-dsa` 特性并加入 `default`，SLH-DSA 用例按它开关。我们的依赖（`bergshamra-dsig`/`bergshamra-keys` 只开 `rustcrypto`，`default-features = false`）不打开任何新特性。证据（只跑元数据命令，未编译）：`cargo tree --offline -i ed448-goldilocks`、`-i x448`、`-i slh-dsa` 均报 "did not match any packages"；重新生成的 `Cargo.lock` 去掉了 `ed448-goldilocks`、`ed448`、`hash2curve`、`x448`、`slh-dsa`，不再有任何预发布版本。ruling 191 的限期例外随之结束：deny.toml `[bans].skip` 的三条删除，`workspace::the_lock_file_holds_no_pre_release_outside_the_dated_exceptions` 改为不带例外的 `workspace::the_lock_file_holds_no_pre_release`。待编译槽验证：SAML 与 JWS 用例、该测试与 `cargo deny check bans advisories`。

**rsa 0.10 与 bergshamra 0.12.2（2026-12-10，P6 计划 Task 33 Step 6 / Task 35）。** 升到 `bergshamra-dsig`/`-keys`/`-xml`/`-c14n` `=0.12.2`（crates.io 发布包原样重新 vendor），`bergshamra-keys` 改用 rsa ^0.10、pkcs1 0.8，`kryptering` 仍是 vendor 的 0.7.1，`uppsala` 仍是 0.12.1。ruling 230 的第三方补丁在新副本上重做：`bergshamra-keys` 与 `bergshamra-dsig` 的 `slh-dsa` 仍是非默认特性（`Cargo.toml` 与 `loader.rs`、`sign.rs` 的 `cfg`，与 0.11.2 副本的补丁相同）。`tsp-ltv` 钉在 0.7.0（`cargo update --precise`）：0.7.1 起要求 `kryptering ^0.8.2`，会从 crates.io 带回预发布的 `ed448-goldilocks`、`x448`。0.12.2 相对 0.11.2 的源码变化：RSA 类型改名到 rsa 0.10 的 `PrivateKey`/`PublicKey`，`RSAKeyValue` 输出去掉前导零；X.509 链构建改为有工作量上限的全路径搜索（同名签发者不再按池内顺序取第一个）；CRL 只在签发者证书经认证后才生效；精确钉住的受信证书不再要求自签名。SAML 包装层只用 `load_x509_cert_der` 取公钥并用钉住的密钥验签，调用点不变。我们自己的 crate（util、infra-identity、infra-cloud-auth、test-suite）同时升到 rsa 0.10、p256/p384 0.14（p521 0.14.1，0.14.0 已撤回且受 RUSTSEC-2026-0662 影响），所有 RSA 私钥运算仍显式盲化（`RandomizedSigner::try_sign_with_rng` 与 `decrypt_blinded`，随机源 `getrandom::SysRng`），`clippy.toml` 改禁 `rsa::PrivateKey::decrypt`。依赖图内不再有 rsa 0.9 与 crypto-bigint 0.5.5（`Cargo.lock` 里 rsa 0.9.10 只剩未编译的 `sqlx-mysql` 引用），`deny.toml` 删除 RUSTSEC-2023-0071 与 RUSTSEC-2026-0387 两条忽略。加密断言仍拒绝：下文"重新启用的条件"中"Marvin 有补丁"已满足，重新启用仍需新 ADR。

## Decision

**用 `bergshamra-dsig`、`bergshamra-keys`、`bergshamra-xml`、`bergshamra-c14n`（均 `=0.11.1`）加 `uppsala =0.12.0` 做 XML-DSig 验签引擎，只启用 `rustcrypto` 后端，关闭 `legacy-algorithms`、`post-quantum`、`pkcs11`。SAML 协议层（Response、Assertion、Conditions、Audience、InResponseTo、重放、元数据、AuthnRequest 签名）在 `infra-identity` 里自己写。V1 不支持加密断言（EncryptedAssertion）。**

精确版本钉死并 `cargo vendor`，vendor 目录排除出 workspace members（沿用 P6 计划 R-11）。`kryptering` 由 `bergshamra` 间接引入，其 `=0.7.0` 与 `rsa =0.10.0-rc.19` 的钉死关系记入 `cargo deny` 允许清单并写明理由。不依赖 `saml-rs`、`risaml`、`ribergshamra`、`saml`、`nornir-auth-saml`：`saml-rs` 与 `nornir-auth-saml` 只当 SAML 层检查清单阅读。

`bergshamra` 是验签引擎，不是即插即用的 SAML 方案。它默认值不安全、缺少 XSW 防护机制，下面三小节是接受它的全部条件。

### 一、库不安全的默认值，必须由包装层全部收紧

以下每一项都要有失败优先测试，样本取自评估报告第 3 节：

1. **XSW 变体库返回 VALID，且没有 reduce 机制。** 包装层只取被已验证 Reference 的 `resolved_node` 覆盖的节点（按节点身份，不按 ID 重新查找），要求 Assertion 恰好 1 个且是文档根 Response 的直接子节点，并按固定路径读取字段（`object_attack` 的后代搜索会读到 `malicious_name`）。`ancestor_attack` 要求 Assertion 的父节点就是文档根 Response。URI 为空的 Reference 视为覆盖根元素
2. **SHA-1 无法通过特性关闭。** 签名与摘要都由包装层在验签前遍历 `ds:Signature` 预检，拒绝表固定在代码中，不可配置
3. **默认特性接受 MD5 和 1024 位 RSA。** 构建时关闭 `legacy-algorithms`，只加载 RSA 与 EC 公钥（HMAC 与 DSA 因管理器里没有对应密钥而天然被拒）
4. **`verify(&str)` 允许 DOCTYPE。** 不调用它。统一用 `Parser::new().with_forbid_dtd(true)` 解析，再调 `verify_all_document_with_source`
5. **Reference 相对路径 URI 在验签前读 cwd 文件。** 预检要求每个 Reference URI 只能是 `#id` 或空
6. **XSLT/XPath 变换在验签前执行。** 预检要求 Transforms 只含 enveloped-signature 与 exc-c14n，其余一律拒绝
7. **属性数无上限（10 万属性解析 16.6 秒）。** 预解析守卫限制总大小、元素深度和属性数，不依赖 uppsala 的深度 128 上限
8. **`element_text()` 只返回第一个文本节点（注释注入陷阱）。** 身份字段统一用完整文本拼接，或遇到注释节点即拒绝；不允许任何地方直接调用 `element_text()` 读 NameID 或属性值
9. **`DsigContext::new_permissive()` 与关闭 `strict_verification`。** 两者都会让已知攻击样本通过（`signature_wrapping_attack2.xml` 在 no-strict 与 permissive 下 VALID）。包装层只用 `new()`，并以回归测试断言 permissive 路径不可达

### 二、沿用 `adr_009` 的 10 项防御，逐项标注来源

标注含义：**库自带** = 引擎已经提供；**包装层补** = 包装层实现；**库层无法实现** = 库特性做不到，只能在包装层变通。

| # | 防御 | 标注 | 做法与说明 |
|---|---|---|---|
| 1 | 预解析守卫 | 包装层补（库只有一部分） | uppsala 有深度 128 与实体展开预算，`with_forbid_dtd` 默认关，无属性数与总大小限制。包装层：256 KiB 上限，拒绝 `<!DOCTYPE`、`<!ENTITY`（含 UTF-16 BOM 检测），限深度与属性数，再以 `with_forbid_dtd(true)` 解析 |
| 2 | XSW 攻击测试 | 包装层补 | 库只拦重复 ID 与（strict 开时）一类位置攻击，其余靠节点身份取用，见第一节第 1 项 |
| 3 | 默认拒绝的算法表 | 包装层补；SHA-1 部分库层无法实现 | 允许表与拒绝表见 `adr_009` 第 3 项，全部由验签前预检实现；SHA-1 只能预检，不能靠特性。`rsa-1_5` 与加密相关项随加密断言一并不支持，见下节 |
| 4 | 仅预置证书，忽略 KeyInfo | 库自带 | `DsigContext::new()` 的 `trusted_keys_only=true`。禁用 `new_permissive` 并加回归测试。预置证书的 X.509 有效期检查（`skip_time_checks`）是否生效**未验证**，Task 21 补测 |
| 5 | 时钟界限 | 包装层补 | 库不涉及。60 秒偏差、Conditions 与 SubjectConfirmationData 两端都校验。补充要求：断言有效期（`NotOnOrAfter` 减去 `NotBefore` 或 `IssueInstant`）不得超过 7 天，超过则拒绝，因为重放缓存窗口上限是 7 天，窗口必须不短于断言可被接受的时间 |
| 6 | Audience、Recipient、Destination、InResponseTo | 包装层补 | 自己写 |
| 7 | 重放缓存 | 包装层补 | 自己写（`saml-rs` 的 `ReplayCache` 是同步 `&mut dyn`，不适合直接用）。复用 Task 17 的 `ReplayGuard`，Redis 不可用时 fail closed |
| 8 | Assertion 结构、StatusCode | 包装层补 | 自己写。"未配置解密时拒绝加密 Assertion"改为"任何加密 Assertion 一律明确拒绝，不尝试解密" |
| 9 | 身份字段读规范化文本 | 包装层补 | 库保留注释节点，`element_text()` 会截断，见第一节第 8 项 |
| 10 | 库版本门 | 包装层补（与库无关） | 无 C 库，不再有 `samael` issue #82 类系统库问题。改为：`Cargo.lock` 钉死、`cargo vendor`、`cargo audit`（需升级到能解析 CVSS 4.0 的版本）、`cargo deny`、全套攻击样本进 CI，外加本 ADR 的 xmlsec1 交叉验证作业 |

### 三、加密断言：V1 不支持（已知缺口）

**原因。** 解密 EncryptedAssertion 需要用 SP 私钥做 RSA-OAEP 解密。RUSTSEC-2023-0071（Marvin 攻击）在 `rsa` crate 上无补丁，依赖树内的 rsa 0.9.10 与 `kryptering` 钉死的 0.10.0-rc.19 都受影响，我们无法自行换版本。`kryptering` 的 `oaep_decrypt!` 开了盲化，但 padding 非常数时间的问题（RustCrypto/RSA#626）未解决，ACS 端点又是公网端点，符合公告的网络计时威胁模型。`bergshamra` 自己的 `.cargo/audit.toml` 也忽略了该公告并建议私钥操作走 HSM。只验签只用公钥，不受影响。

**行为。** 收到含 EncryptedAssertion 的响应时，在预检阶段返回明确的 `SamlRejection`（专用变体，错误信息说明"加密断言不受支持，请在 IdP 侧改为只签名不加密"），不尝试解密，不加载 SP 私钥参与任何解密。

**影响。** 只能使用"签名但不加密的 Assertion"（POST 绑定在 TLS 上传输）。使用加密断言的 IdP 需要在 IdP 侧改配置。SAML provider 配置页必须提示这一点。对照 `adr_009`：`samael` 路线也只支持 AES-128 的加密断言（AES-192/256 是未合并 PR #90），所以这一缺口相对原方案是"AES-128 加密断言也不再支持"。

**与"和原项目全量对等"的关系。** 这是对设计"全量对等"目标的一处已知偏离，必须登记到设计附录 A 的验收状态（A.3.7 SAML 行），标注为已知缺口，而不是静默省略。

**重新启用的条件。** 满足其一才可重新评估，并需要新 ADR：Marvin 有补丁（`rsa` 发布修复版且 `kryptering` 跟进）；或有经过测试的常量时间 RSA-OAEP 解密实现。若届时必须支持，另需统一失败响应、限速，并评估 PKCS#11；估计增量约 1 人周（评估报告估计，不是承诺）。

### 四、交叉验证：CI 里的仅测试用 xmlsec1 作业

CI 增加一个作业：同一批攻击样本（评估报告第 3 节与 Task 21 的样本）以及 Keycloak 真实响应，同时喂给 xmlsec1 与我们的验证器，两者的接受与拒绝结果必须一致，不一致即失败并人工裁定。样本来源可复用 `samael` 的 test_vectors。

xmlsec1 只存在于该测试作业的容器里，不链接进任何构建产物，不进入生产镜像，不进入开发者必须安装的依赖，开发者本机缺少 xmlsec1 时该作业不运行也不影响 `cargo test`。这与"不依赖系统库"不矛盾，因为被约束的是网关的构建与运行依赖，而不是独立验证用的参照实现。

### 五、没有验证的部分与 Task 21 入口条件

以下事项评估时**没有验证**（评估报告第 9 节）。前四项是 P6 Task 21 开始前必须补做的**入口条件**，任何一项失败都必须报告控制方，并可能触发下节的回退：

1. `x86_64-unknown-linux-musl` 与 `aarch64-unknown-linux-gnu` 的 `cargo check --target`，以及无 C 编译器环境下的构建
2. xmlsec1 交叉对比（第四节的作业至少跑通一次）
3. ADFS 样本 SHA-384/512（ruby-saml `adfs_response_sha{1,256,384,512}.xml` 的证书是双重编码，评估时装载失败，需修正样本装载后重跑）
4. 对其余候选库（`saml-rs`、`risaml`、`nornir-auth-saml`、`saml`）跑同一批攻击样本，确认没有比 `bergshamra` 加包装层更好的选择

其余未验证项在 Task 21 内以失败优先测试补验，不作入口条件：预置证书 X.509 有效期检查、DSA 样本、Reference 相对路径读 cwd 文件的实测、验签前 XSLT 执行的实测、属性数缩放曲线、Keycloak 真实响应、uppsala W3C 一致性套件与 bergshamra xmlsec 套件的复跑。

### 六、触发条件与回退路径

出现以下任一情况，停止依赖并发起新 ADR：`bergshamra`（或其 `uppsala`、`kryptering`）出现签名绕过漏洞且 30 天内上游未修；12 个月无提交或维护者活动而相关公告未关闭；P6 攻击套件无法在包装层改动内全部通过。回退路径有两条，均需新 ADR：`adr_009` 备选的 xmlsec1 薄 FFI 封装，或回到 `samael`（这会恢复系统 C 库依赖，需要重新征得项目负责人同意）。

### 七、项目健康风险与缓解

风险：单维护者；整个栈创建于 2026-02 之后，历史很短；加固 PR #27 自 2026-07-20 未合并；无 SECURITY.md，无公开披露流程；历史上 2026-07 有集中的加固提交（#22、#23、#26），说明此前这些缺陷存在。

缓解：精确钉版本并 vendor；可在 vendor 副本里自行合入 PR #27 的限制；与作者建立联系渠道；季度复审版本、issue 与 RustSec；**可替换边界**：`ports::identity::SamlVerifier` trait 保持不变，`SamlRejection` 与 `VerifiedSaml` 不暴露 `bergshamra` 或 `uppsala` 类型，库类型不进入 `app` 与 `domain`，需要时可以换引擎而不动 `app`。

## Alternatives Considered

**继续 `samael` 加 xmlsec（`adr_009`）。** 自带 reduce 与 Audience、时间窗、InResponseTo 检查，工作量更小。被拒绝的原因是项目负责人不接受 Linux 部署携带 libxml2、xmlsec1、OpenSSL 系统库，以及这些库在认证路径上的公告成本。仍保留为回退路径之一。

**xmlsec1 薄 FFI 封装。** 仍带同样的系统库和 CVE 暴露，另加我们自己的 unsafe FFI 面，`adr_009` 估计 4 至 6 人周。同样违背不带系统库的要求。

**自研 exc-c14n 与 XML-DSig。** `adr_009` 与设计认为风险高于引入 C 库，评估没有改变这一判断。`nornir-auth-saml` 与 `saml` 正是这条路线，质量证据最弱（单作者、很新、下载量低），不依赖。

**`saml-rs`、`risaml`。** 提供 SAML 层，但依赖旧的 `bergshamra` 0.9.x（与我们的 0.11.1 会形成两份），单人维护，安全默认值需要全部显式覆盖（如 `ReplayPolicy::DisabledForCompatibility`），不依赖，只当检查清单读。

**`ribergshamra`。** `bergshamra` 的 fork，已有类似 PR #27 的限制，但把栈拆成第二份（`riptering`、`ritsp-ltv`），下载量 2,429，供应链更分散，不依赖。建议只参考其限制的实现。

**V1 支持加密断言。** 需要先解决 Marvin，见 Decision 第三节。不接受在无补丁的 RSA 解密路径上暴露公网端点。

## Consequences

收益：

- 默认依赖图没有 C 库，构建与运行镜像不再需要 libxml2、xmlsec1、OpenSSL 系统包，P6 计划里的 Homebrew 系统库安装、`LIBCLANG_PATH`、`OPENSSL_DIR` 与 track A 合并前的系统库确认都可去掉
- 去掉 C 库带来的内存不安全面与 CVE 监控负担
- 验签引擎的 `DsigContext::new()` 默认值是为 SAML 设计的，仍保留了信任预置证书等有价值的行为

代价与风险：

- 包装层约 6 至 7 人周（评估报告估计，不是承诺）：预解析守卫 0.5、XSW 节点身份取用与结构检查 1.5、算法与变换与 URI 预检 0.5、SAML 条件校验 1.0、元数据与 AuthnRequest 签名 1.0 至 1.5、攻击套件与 Keycloak 样本 1.0、vendor/CI/审计 0.5。其中大部分是 `adr_009` 十项防御本来就要做的，相对 `samael` 路线的增量约 2 至 3 人周（reduce 逻辑、`samael` 自带的受众与时间与 InResponseTo 检查、元数据）
- 证据基础明显弱于 xmlsec1：8 个月历史、单维护者、评估时实测样本有限。接受它的前提是钉死并 vendor、攻击套件进 CI、xmlsec1 交叉验证作业、季度复审，这些少一项就不应上线
- XSW 防护与注释注入防护从库内转到我们自己的代码，这是漏洞最容易出现的位置，需要独立评审
- V1 不支持加密断言（已知缺口，附录 A 登记），部分企业 IdP 需要改配置
- 依赖树里同时存在两版 `rsa` 与 `crypto-bigint`，由 `kryptering` 驱动，升级不由我们控制
- Task 21 开始前有四项入口条件要补做，其中任何一项失败都可能触发回退
- 本 ADR 取代 `adr_009`：`adr_009` 的 Status 改为 `Superseded by ADR 034`，其正文作为历史保留，其中的 10 项防御编号在本 ADR 中沿用

## 补记：预发布 `antlr4rust` 的移除（[协调方按推荐裁定 2026-12-07：ruling 185]）

ruling 181 的只读核对（lane deps-batch-cap，分支 `feature/deps-batch-cap` 提交 1f5ee53e35f）发现 `antlr4rust 0.3.0-rc2` 不是 SAML 栈带入的，而是 `cel-parser 0.10.1` 的非可选依赖（`^0.3.0-beta2`，没有 0.3.x 正式版），无法靠收窄特性去掉。按推荐做法 (a) 迁移：`litellm-domain`（`guardrails/cel_cost.rs`、`platform/policy/condition.rs`）与 `litellm-infra-guardrails-local`（`cel/{mod,policy,alert_filter,functions}.rs`）从 `cel-parser 0.10.1` + `cel-interpreter 0.10.0` 换到 `cel 0.16.1`（2026-11-24，MIT，纯 Rust，`default-features = false`），它依赖正式版 `antlr4rust ^0.6.0`（`bit-set`、`byteorder`、`lazy_static`、`murmur3`、`once_cell`、`parking_lot`、`typed-arena`、`uuid`，均为正式版；`better_any` 随 0.3 一起离开）。不 vendor：`vendor/` 只放 `[patch.crates-io]` 替换的 SAML 栈（本 ADR），`cel` 从 crates.io 取，无补丁。保存时的上限、拒绝原因、函数集与失败关闭不变；`cel` 0.16 按 CEL 规范带来的求值差异逐条写在设计 §8.20.8"执行"行。验证（编译槽）：重新生成 `Cargo.lock` 后不再有 `cel-parser`、`cel-interpreter` 与任何预发布 `antlr4rust`，`workspace::the_cel_engine_is_the_stable_cel_crate_without_its_optional_features` 钉住这一点。仍在树内的预发布依赖只剩 ruling 181 列出的 `ed448-goldilocks`、`x448`、`slh-dsa`（等用户裁定）。
