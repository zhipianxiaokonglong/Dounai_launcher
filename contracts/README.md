# 契约文件

启动器 v2 的角色、包格式与本地状态以本目录为单一真源。Rust 侧类型定义、跨仓一致性 CI 与发布工具都以这里的文件为准。修改任一文件后，先运行校验，再同步依赖这些文件的代码与样例。

**契约在正式完工前不冻结。** M0 那次“先冻结再实现”让后续每个阶段都在为早期形状擦屁股；现在按需要直接改字段，不叠加兼容分支、不为改一个字段升文件名版本号。文件名里的 `v1`/`v2` 只标识格式代次，不表示已冻结。唯一约束是改完必须同步校验器、CI、样例、Rust 类型与文档，不允许只改一半。

## 文件

| 文件 | 用途 | 写入方 |
|---|---|---|
| `roles-v1.json` | 五值封闭枚举、规范端口、health 路径、契约探测路径 | 启动器仓，编译期内嵌 |
| `module-v2.schema.json` | zip 包与 dir 目录实例共用的 manifest | 发布者，`pack` 工具生成 |
| `catalog-v2.schema.json` | 由各源登记公钥签名的索引、版本单调性与新鲜度 | 该源的发布流水线 |
| `source-v1.schema.json` | `state/installed.json` 的实例记录、来源与 active 槽 | 启动器 |
| `sources-v1.schema.json` | `state/sources.json` 的源注册表、catalog 公钥与每源水位 | 启动器 |
| `trust-v1.schema.json` | `state/trust.json` 的公钥信任列表（只管包签名） | 启动器 |
| `retention-v1.schema.json` | `state/retention.json` 的旧版保留策略 | 启动器 |
| `chains-v1.schema.json` | `state/chains.json` 的模块启动链路注册表 | 启动器 |
| `endpoints-v1.schema.json` | `state/endpoints.json` 的运行时端点清单（input/llm/output/dexkit） | 启动器 |
| `install-v1.schema.json` | `state/install.json` 的双根、安装模式与 uv 定位 | M5 安装器写，M1 夹具可写 |
| `deps-v1.schema.json` | `state/deps/<instance_key>/<sha256>.json` 的 generation 元数据 | 环境引擎 |
| `source-adapter-v1.md` | `SourceAdapter` trait 的接口与不变式 | 启动器仓 |
| `source-token-v1.md` | 源邀请码的一行格式、校验位边界与解析规则 | 启动器仓 |
| `validate.mjs` | 零依赖契约校验器 | 启动器仓 |
| `check-upstreams.mjs` | 核对角色声明、DexKit 与六个仓源码是否一致 | 启动器仓 |
| `examples/*.v2.json` | 五个角色与 DexKit 的 schema 校验样例 | 启动器仓 |
| `examples/state/*.json` | `install.json`、`deps.json`、`sources.json`、`chains.json` 与 `endpoints.json` 的状态数据样例 | 启动器仓 |

## 五个角色

| role | 规范端口 | health | active 上限 | 第三方 | 可降级 |
|---|---|---|---|---|---|
| `input` | 8101 | `/healthz` | 1 | 可 | 否 |
| `llm` | 8102 | `/v1/healthz` | 1 | 可 | 否 |
| `output` | 8103 | `/api/health` | 1 | 可 | 是，`text_only` 与 `text_fallback` |
| `shell` | 无 | 无 | 1 | 可，仅限显式激活 | 否 |
| `auxiliary` | 动态分配 | 可选 | 无 | 可 | 是 |

三条规则：

1. manifest 出现未列出的 `role` 时硬拒，并提示需要更高版本启动器。不得降级成 `auxiliary`。
2. 只有 active 实例占规范端口，其余并存实例使用 `18101` 起的备用端口段。备用端口按**整张已登记实例表**顺序分配，单实例启动、一键启动与实例视图共用同一份结果；只按当前实例算会让每个非 active 实例都拿到 `18101`。组装层只认 8101、8102、8103，因此三上游零改动。
3. 新增与 `input`、`llm`、`output` 同级的数据面角色，需要同时改组装层的端口、事件转发与解析代码，本版不做。

`active` 槽不允许长期空着。一个 role 已经有实例却没有 active 不是可用状态：这些实例全落在备用端口段，组装层一个都连不上。三条路径负责补齐：

| 时机 | 行为 |
|---|---|
| 安装（在线目录 / 本地 zip） | 槽为空就把刚装的这个实例设为 active，`InstallResponse.activated` 回传该实例的 ID |
| 导入本地目录 | 同上。用户亲手指定的目录等同于一次显式指名，C 类也允许上位 |
| 卸载或解除登记 | 卸掉的若是 active，按 `instance_id` 字典序补一个同 role 的实例 |
| 启动器启动 | 扫一遍 `input`/`llm`/`output`，把历史遗留的空槽一次性补上 |

槽已占用时新装的实例不动槽位，退居备用实例，由用户在卡片菜单里显式切换。`C` 类签名包不享受安装时的自动上位——用户对该包的确认针对的是“安装”，不是“让该包接管链路”；只有亲手挑的本地目录算显式指名。

`health` 有两个超时，含义不同：`timeout_ms` 是单次 GET 的请求超时；`startup_timeout_ms` 是从 spawn 到“health 必须通过”的总预算（`input` 60 秒，`llm` 与 `output` 90 秒，缺省 60 秒）。冷启动要加载解释器与全部 import，用单次请求超时当启动预算会在服务真正起来之前就判失败。预算用尽只表示“没在预期时间内就绪”，不杀进程：进程仍在时快照保留 `pid`、阶段记 `failed` 并写明超时原因，用户可先停止再启动；若事后探测发现进程一直健康，`mark_recovered` 把状态收回到 `running`（`contract` 仍为 `not_checked`）。

## 第三方界面

`shell` 允许第三方模块填槽。呈现层只做本地 HTTP 客户端，不占规范端口。启动器不向界面注入密钥，也没有从界面调用管理命令的通道。`input` 与 `llm` 同样允许第三方，且接触用户输入与对话内容。

第三方界面受四条约束：

1. 不能自动成为 active。首次激活前单独确认一次，确认框默认焦点在“取消”。
2. 卡片与窗口常驻显示“第三方界面 · 发布者名称”，不显示 official 徽标。`category` 只能是 `optional`。
3. `required_contract` 为 `null`。启动器不做 HTTP 契约探测。`consumes` 只用于核对 manifest 的 `depends_on`。
4. `health` 为 `null`。切换后不设健康门禁，保留“切回上一个界面”入口供手动回退。

警告：激活第三方界面前，确认文案须写明“启动器无法验证界面内容”。不披露时，仿冒的配置页可能诱导用户输入密钥。

## 契约探测路径按上游实测填写

三个数据面角色的契约端点路径与返回结构并不相同，激活前按 `expect.shape` 分别断言。

| role | 探测路径 | 返回形状 | 最小断言 |
|---|---|---|---|
| `input` | `GET /v1/contract` | JSON Schema 文档 | 含 `x-contract-version`，不低于 1.1 |
| `llm` | `GET /v1/contract` | `contract_manifest` | 含 `service`、`service_version`、`contracts`；情绪契约版本 2；12 类标签齐全 |
| `output` | `GET /api/v1/contract` | `contract_document` | 含 `contract_version`、`contract_hash`、`tags`、`output`、`errors`；12 类标签齐全 |

## 校验

在项目根目录运行：

```bash
node contracts/validate.mjs
node contracts/check-upstreams.mjs
```

`validate.mjs` 零依赖，按 `module-v2.schema.json` 校验六份样例与五份状态样例，并核对角色枚举与样例的端口、health、依赖。当前 202 项断言全部通过。CI 另用 ajv 编译九份状态 schema，并对 manifest 与状态样例做数据级校验。

负例覆盖未知 role、路径穿越、缺 `pubkey` 与未验证实例自动更新。M1 新增的负例覆盖相对路径、哈希格式与未知 `kind`。M8 新增的负例覆盖 catalog 自述 `pubkey`、缺 `signer_fp`、源条目缺指纹、内置源可删除、社区源可自动更新、公共后缀白名单与撤销后仍启用。

`check-upstreams.mjs` 从组装层、三个数据面上游与 DexKit 的源码解析 GET 路由、端口与 manifest，逐项比对 `roles-v1.json`。默认读取工作区根目录下的六个仓；用 `--root` 指向别的检出布局，用 `--roles` 指向另一份角色契约做负例测试。源码缺失、路径不一致或正则零匹配都判失败，不把检查不适用当成通过。

[contracts.yml](../.github/workflows/contracts.yml) 在每次 push 与 PR 检出五个上游仓。job 依次运行两份校验器。ajv 接着编译九份状态 schema，校验六份 manifest 样例与五份状态样例。workflow 不设跳过条件，也不使用 `continue-on-error`。

`validate.mjs` 不校验 `format` 关键字。draft 2020-12 把 `format` 当注释，所以时间字段另用 `pattern` 断言 UTC 格式。CI 的 ajv 带 `-c ajv-formats` 编译九份状态 schema，对六份 manifest 样例与五份状态样例做数据级校验，`date-time` 在 CI 生效。本地复核命令见 workflow，需装 `ajv-cli@5` 与 `ajv-formats@3`。

## 导入期 v1 → v2 转换边界

上游五仓的 `manifest.json` 是 v1：没有 `schema_version`、`role`、`variant`、`runtime`，签名段只有 `algo` 与 `value`。启动时用 module-v2 的 `PackageManifest` 解析这份清单，会报 `missing field pubkey`。此前目录登记只把这句原文丢给用户，还附带“确认 manifest.json 存在且可读”，把人往文件没读到的方向引。现在区分两种做法：

- **运行时不兼容**。`build_start_request`、`prepare_instance`、卡片展示与管理页地址都只读 module-v2，没有“碰到 v1 就换一套解析”的分支。
- **导入期转换**。本地目录导入向导把 v1 当预填素材，用户补齐缺的字段后生成一份完整 v2 清单。运行时读的是生成物，从头到尾没见过 v1。这是数据转换，不是兼容层。

只开三个入口：`scan_local_modules`、`add_local_module`、`add_local_modules_bulk`，以及新增的 `preview_v1_manifest` 与 `convert_v1_manifest`。`install_module`（catalog）与 `install_local_package`（zip）一行不动，v1 包照旧硬拒。

| 来源 | 处理 |
|---|---|
| 用户拍板 | `module_id` 的 namespace、`role`、`variant`、`ports`、依赖准备方式 |
| 自动推导，确认前可改 | `entry.command`、`runtime.python`、依赖文件名 |
| v1 原样带过 | `name`、`version`、`entry.env` 的非端口值、`health`、`permissions.devices`、`admin_ui` 的白名单字段、`model_packs` |
| 强制代换 | `category: optional`、`signature: null`、`files: {}`、`publisher_fp` 不写、`verdict: C`、不自动更新；`{repo}` 换成 `{module_dir}`，写死的端口换成 `{port}`，源码目录里的 `.venv` 换成 `{venv_python}` |

后两项不给输入框。“让用户补字段”若能把 `category`、`signature` 或 `publisher_fp` 也补上，就成了把本地目录伪装成官方签名包的通道。裁掉 v1 `admin_ui` 的 `config_source`、`endpoints`、`note`，也是因为 v2 的 `admin_ui` 是封闭对象，多一个键就过不了校验。

生成物写 `data_root/instances/<instance_key>/manifest-v2.json`，`installed.json` 的实例记录多一个可选 `manifest_path` 指向生成物。源码目录只读，`git status` 保持干净。运行时所有读清单的位置统一走 `AppStateV2::manifest_file()`：有 `manifest_path` 读生成物，否则读模块根的 `manifest.json`。zip 实例不得写这个字段，`source-v1.schema.json` 有对应约束。解除登记时只删这份生成物，不碰源码目录。

**语义不只是字符串替换**。v1 假设用户已在源码目录建好 `.venv`；v2 由启动器按依赖快照在实例目录重建，首次启动要重新装依赖。向导必须写明这一点，否则启动失败会被当成转换坏了。目录确认门禁（`head_confirmed`）仍观察源码目录，不把生成物算进指纹。

预览与确认之间用 v1 原文的 SHA-256 比对，源码被改动就要求重新预览。生成前用 `PackageManifest::parse` 与 `ModuleManifestV2` 各校验一次，校验不过不落盘，登记失败则删掉刚写的生成物。

## 发布工具

`src-tauri/src/bin/pack.rs` 与 `sign_catalog.rs` 按本目录契约产出可安装的包与索引。在 `src-tauri/` 目录运行：

```bash
cargo run --bin pack -- keygen --out-private k1.priv --out-public k1.pub --key-id K1 --meta keys/K1.json
cargo run --bin pack -- pack --dir <源目录> --key k1.priv --out module.zip
cargo run --bin pack -- verify --pubkey k1.pub --zip module.zip
cargo run --bin sign_catalog -- sign --key k5.priv --catalog catalog.json --out signed.json
cargo run --bin sign_catalog -- verify --pubkey k5.pub --catalog signed.json
```

`pack` 扫描源目录生成 `files`，把带 `pubkey` 的签名段写进 zip 内的 `manifest.json`，不改写源目录。打包后立即自检，输出 catalog 条目要用的 `sha256`、`size` 与 `publisher_fp`。`sign_catalog` 固定用 K5 签名，拒绝有效期超过 7 天的索引。两把钥匙均已生成，登记文件是 `keys/K1.json` 与 `keys/K5.json`；模块包上传到 SourceForge 的 `dounai-releases` 项目，流程见 [docs/SIGNING.md](../docs/SIGNING.md) 第 5 节。

`keygen` 拒绝覆盖已存在的文件。`--meta` 只写公钥、指纹与用途，不含私钥。密钥体系、保管与轮换规程见 [docs/SIGNING.md](../docs/SIGNING.md)。

`canonical_payload` 剔除整个 `signature` 段，`key_id`、`signed_at` 与 `pubkey` 不在签名覆盖内。`pubkey` 不靠签名保护：能验通即证明签名者持有对应私钥，替换公钥后验签必失败。完整 schema 校验由 [contracts.yml](../.github/workflows/contracts.yml) 的 ajv 承担，工具只做结构性检查。

## 定稿时收紧的口径

以下口径按代码事实收紧或补全：

1. `version` 只接受 SemVer 三段，不含预发布与构建元数据。`0.3.3-agent` 是合法 SemVer 预发布串，光写“严格 SemVer”挡不住把变体塞进版本串。变体由 `variant` 单独声明。
2. `runtime` 对 `shell` 不必填，`entry.command` 用 `{module_dir}` 指向包内 exe。`shell` 只启动本地 exe，其余角色必须含 `{venv_python}`。zip 包解压在 `data_root/instances/<key>/package`，`{install_root}` 是只读程序根，指向该目录会导致首个 shell 发布包启动失败。
3. `model_packs` 设为可选字段。字段沿用 v1，待后续细化。
4. v1 的 `reserved` 段未纳入 v2。默认禁用等语义改由 `category: reserved` 与验签结果裁定。
5. `active` 对象不含 `auxiliary` 键。该角色没有 active 上限，用槽位表达会产生假的单选约束。
6. `last_seen_version` 放在 `installed.json` 的 `catalog_state`，按 `publisher_fp/module_id/variant` 天然隔离，不按源再拆。M8 把每源的 `sequence` / `expires` 水位移到 `state/sources.json`，`catalog_state` 只保留 `last_seen_version`。
7. 三个契约端点的返回结构不同，`required_contract.expect.shape` 分别为 `json_schema`、`contract_manifest`、`contract_document`。本版不做统一 schema 化。
8. 官方 `module_id` 采用 `dounai/` 加 v1 标识。namespace 只是命名，不表示信任；“官方”标签只由内置 K1 指纹验通授予。
9. `roles.json` 定名为 `roles-v1.json`，文件名带版本，便于后续不兼容升级。
10. 六份样例的 `signature` 为 `null`、`files` 为 `{}`。样例只用于 schema 校验，不可安装；`category` 表示目标发布形态，正式包须由 K1 签名后才生效。
11. `entry.command` 允许写 `{venv_python} -m <pkg>`：引擎同步依赖时不安装项目自身（`--no-install-project`），由启动器在包根存在 `src/` 时把该目录前置进 `PYTHONPATH`。发布方因此可以按“包根 + src 布局 + uv.lock”组织代码，无需在包内再写一份安装步骤。flat 布局不加路径，`-m` 本来就能从工作目录解析包；`entry.env` 自己声明 `PYTHONPATH` 时启动器把 `src/` 拼在原值前面，不覆盖。

## 变更规则

- `roles-v1.json` 增加或删除 `role` 时，同步改 `module-v2.schema.json` 的 `role` 枚举、`source-v1.schema.json` 的 `active` 键集合、`catalog-v2.schema.json` 的条目枚举与六份样例。
- 字段语义不兼容时直接改本份契约并同步所有消费者，不叠加兼容分支。只有存在**已分发制品**且需要同时读新旧两代格式时才升文件名版本号；正式完工前没有这种制品。
- M8 直接改 `catalog-v2` 与 `source-v1`：`signature.key_id` 从 `K5` 常量放开为展示用字符串，新增必填 `signature.signer_fp`；`catalog_state.sequence/expires` 从必填改为“M8 起停止写入”的废弃字段，实例新增可选 `source_id`。新增 `sources-v1.schema.json` 与 `examples/state/sources.json`。官方 catalog 尚未签发，没有已分发制品，因此不升文件名版本号、不写读取旧 catalog 的兼容分支；旧 `installed.json` 里残留的 `sequence/expires` 只读不判。
  <!-- stc-disable-next-line: 下一行含 M6 产品术语，STC G6 判为套话属误报 -->
- M6 新增 `chains-v1.schema.json` 与 `examples/state/chains.json`，不改既有 schema：`chains` 空数组合法（默认链路不落盘，由实例表按 active 隐式生成），`steps` 只存 `instance_id`，最多 32 步且不得重复，悬空引用合法并由读取方标记而非回写。运行进度不写入该文件。`validate.mjs` 断言 131 → 148，CI 同步加 schema 编译与样例校验。
- 签名算法标识由 `SHA-256 + Ed25519` 改为 `Ed25519`。改动发生在任何包或 catalog 对外发布之前，没有已分发制品，不升文件名版本号；`validate.mjs` 用负例断言拒收旧值。发布后如需再改，必须升版本。
- `module-v2.schema.json` 的 shell 分支由 `{install_root}` 收紧为 `{module_dir}`，同步改 `m2/manifest.rs`、`examples/dounai-ui.v2.json`、两处测试夹具与 `validate.mjs` 的负例。收紧时已分发的三个 zip 都是数据面模块，不含 shell，因此不影响旧制品，不升文件名版本号、不写兼容分支；首个 shell 包（`dounai-ui 0.3.1`）在收紧之后才发布，按新规则打包。
- 源地址与下载地址的 URL 约束从“必须 https”放宽为“公网必须 https、回环地址允许 http”。回环指 `127.0.0.0/8`、`localhost` 与 `::1`，用于本机测试源；`catalog-v2` 与 `sources-v1` 两份 schema 的 URL pattern 同步改，`validate.mjs` 断言 153 → 154，新增一条回环 http 正例；原有的公网 http 负例继续生效。白名单派生仍从地址取主机，回环源的 `host_suffixes` 固定含回环主机本身。信任模型不变：添加源仍须展示完整指纹并显式确认。
- 新增 `source-token-v1.md` 与 `src-tauri/core/src/m2/source_token.rs`：邀请码只携带地址与公钥，指纹从公钥现算、白名单从地址派生，校验位只防粘贴损坏。运行时与 `source_token` 工具共用 `issue`/`parse`，不新增状态文件，不改 `sources-v1` 字段。
- `validate.mjs` 的失败项不得通过放宽 schema 消除。允许例外时，在断言里写明理由。
- M1 新增 `install-v1.schema.json` 与 `deps-v1.schema.json`。`module-v2.schema.json` 只改 `runtime.deps` 与 `runtime.snapshot_sha256` 的 `description`，字段类型、必填与取值未变，不升文件名版本号。
- M2 把 `deps-v1` 的落盘路径改成内容寻址 generation，只改 `description`，字段与取值不变，不升文件名版本号。
- M2 收紧 `module-v2` 的 `entry.env` 键名与 `runtime.deps.path`、`deps-v1` 的 `instance_id`、`install-v1` 的绝对路径。新增约束只挡原先允许的非法值，不改已有合法样例，不升文件名版本号。
- M5 前置的 v1 导入期转换给 `source-v1` 的实例加可选 `manifest_path`，并写清 `module-v2` 的 `schema_version` 只约束运行时、不禁止导入期转换。字段可选，旧 `installed.json` 不用迁移；zip 实例写这个字段由新增的 `allOf` 硬拒。`validate.mjs` 断言 150 → 153。
- 新增 `package_seq`：`module-v2` 的 manifest、`catalog-v2` 的条目与 `source-v1` 的实例各加可选整数，缺省 1。包序列只在 `publisher_fp/module_id/variant/version` 内比较，模块版本变化时从 1 重新起算。现网已有包和 catalog 条目不含该字段，按缺省 1 读，不补签；新发布的重打包必须升序列，且 manifest 与 catalog 取值一致。`validate.mjs` 断言 178 → 188。
- 放宽 `module-v2` 的 `files` 键名，允许 `@`。Tauri 图标实际使用 `128x128@2x.png`，运行时 `validate_relative_path` 本来就接受这个字符，收紧只发生在校验器。路径穿越、绝对路径与盘符仍拒绝，不升文件名版本号；`validate.mjs` 断言 188 → 189。
- 新增 `endpoints-v1.schema.json` 与 `examples/state/endpoints.json`：启动器写出的运行时端点清单，键只允许 `input` / `llm` / `output` / `dexkit`，值只接受 `http://` + 回环地址 + 端口 + `/` 结尾。`validate.mjs` 断言 189 → 195，CI 同步编译 `endpoints-v1` 并校验样例。
- 新增 `examples/dexkit.v2.json`（`auxiliary` / `tooling`），端点构建按 `module_id` 末段 `dexkit` 识别 DexKit，同时覆盖 `dounai/dexkit` 与本地目录 `local/dexkit`；`contracts.yml` 增加 DexKit 仓检出，`check-upstreams.mjs` 核对 DexKit manifest 与 `/v1/health`。`validate.mjs` 断言 195 → 202。

警告：把 `unknown_role_policy` 改成降级为 `auxiliary`，第三方模块会绕过契约自检。不要改这个值。

说明：**运行时**不读取 v1 manifest，不设兼容层；但本地目录导入向导允许在用户逐项确认后，把 v1 清单补成完整的 v2 清单，生成物另存数据根，源码目录不写。边界见下节。`permissions` 只作声明，启动器不做能力沙箱；目录实例固定按未验证处理，不承诺入口文件哈希，也不自动更新。

## M0 实施状态

M0 实施清单的四项工作已交付到本分支。

- 跨仓一致性 CI 与两个发布工具见 [contracts.yml](../.github/workflows/contracts.yml) 和“发布工具”一节。
- `launcher-core` 位于 `src-tauri/core`，是不依赖 Tauri 的独立 crate。签名与路径安全模块已迁入，`paths` 与 `AdminHost` 接口已冻结。CI 的 `core` job 单独跑无窗口单测。
- Tauri 固定为 `=2.12.5` 并启用 `unstable`。capability 维持最小集，升级检查清单见 [TAURI_UPGRADE.md](../docs/TAURI_UPGRADE.md)。

M5 的一项前置工作已完成：K1 与 K5 于 2026-11-13 生成并内置到 `state_v2.rs`，公钥登记在 `keys/K1.json` 与 `keys/K5.json`。私钥离线保管，不进仓库与 CI。模块包托管在 SourceForge 的 `dounai-releases` 项目，官方 catalog 尚未签发，发布流水线仍属 M5。

以上工作全部限定在 Windows。Windows 专属进程代码放进 `process/win`，不写跨平台 trait 的空壳。

## M1 契约增量

M1 新增两份状态 schema，不改 M0 已冻结的约束。

| 状态文件 | 契约 | 写入方 |
|---|---|---|
| `state/install.json` | [install-v1.schema.json](install-v1.schema.json) | 安装器写一次，之后只读 |
| `state/deps/<instance_key>/<sha256>.json` | [deps-v1.schema.json](deps-v1.schema.json) | 环境引擎 |
| `state/deps/<instance_key>/<sha256>.lock` | 无 schema，内容是 uv 的 pinned snapshot | 环境引擎 |
| `state/runtime.json` | 无 schema，引擎内部状态 | 环境引擎 |

说明：`state/runtime.json` 记 `install_mode`、`python_install_dir`、`python_build_id`、`uv_version` 与每个实例的 `snapshot_sha256`、`source_kind`、`snapshot_pinned`，不进跨仓契约。`snapshot_pinned` 为 false 表示包内没声明 pinned 哈希，这份快照是运行时算出来的。锁文件的哈希放在这里，是为了让篡改锁文件时有一个独立比对点。这只防意外改动，不防本地恶意改写。

注意：`source-v1.schema.json` 的 `instance_id` 允许含 `/`，例如 `dounai/omninexus@stable@main`。引擎拼状态路径前先把标识编码成不含斜杠的 key。`install-v1` 的两个根不得相同，这条由 `Paths::new` 校验，schema 表达不了跨字段比较。

## M2 状态格式变更

锁与元数据从每个实例一份可变文件，改成按内容哈希命名的不可变 generation。改动只在 `state/` 内，`deps-v1` 的字段与取值不变。

| 项 | M1 | M2 |
|---|---|---|
| 锁路径 | `state/deps/<instance_key>.lock` | `state/deps/<instance_key>/<sha256>.lock` |
| 元数据路径 | `state/deps/<instance_key>.json` | `state/deps/<instance_key>/<sha256>.json` |
| venv 路径 | `instances/<instance_key>/venv`，原地 sync | `instances/<instance_key>/venvs/<generation>`，新建走 `.staging` 后原子 rename |
| 提交点 | 锁、元数据、venv、`runtime.json` 多次写 | 只有 `runtime.json` 一次原子写 |
| 崩溃后果 | 可能留下锁新、哈希旧，或环境新、状态旧 | 旧 generation 的锁与 venv 都还在，旧 `runtime.json` 照常可读 |

`runtime.json` 引用的 generation 必须先落盘，写入后永不改写。同一 generation 重复提交是幂等的，元数据保留首次生成时间。残留 generation 的清理由 M2 旧版保留策略统一处理，不在环境引擎里删。

`prepare_instance` 按实例的 `source_kind` 决定快照语义。zip 包的签名 manifest 声明了 `runtime.snapshot_sha256` 时必须与解析结果一致，不符硬拒；**没声明则放行**，记成 `runtime.json` 里的 `snapshot_pinned = false`，界面标注“快照未锚定”。`kind = uv_lock` 的包本来就有签名包内 `uv.lock` 作锚点，缺这个字段不算问题。dir 允许重解析，哈希变化时把 `previous_sha256`、`current_sha256` 与观察时间记进 `runtime.json`，交 M4 提示重新确认。

## M2 契约收紧

| 位置 | 新约束 |
|---|---|
| `module-v2` 的 `entry.env` | 键名只用大写字母、数字与下划线；禁止 `UV_` 前缀与 `PATH`、`PYTHONPATH`、`PYTHONHOME`、`VIRTUAL_ENV` 等引擎保留键 |
| `module-v2` 的 `runtime.deps.path` | 拒绝绝对路径、盘符、反斜杠与 `..` 段 |
| `deps-v1` 的 `instance_id` | 长度不超过 128，字符限白名单，斜杠分段不得为空、为 `.` 或为 `..` |
| `install-v1` 的绝对路径 | 接受 UNC 双反斜杠前缀，拒绝控制字符、相对路径与尾部的点或空格 |

`validate.mjs` 为四处收紧各配了正例与负例，合计从 84 项增至 107 项；签名算法标识纠错后又补一条正例与一条负例，现为 109 项。脚本固定断言总数，增删断言必须同步更新常量。`examples/state/` 放两份合法状态数据，CI 用 ajv 对这两份样例做数据级校验，不再只编译 schema。引擎的键名格式与契约一致，只接受大写；保留键另按大小写不敏感判断，比契约多一层，两层都要保留。

`module-v2.schema.json` 只改了两处说明文字。`runtime.deps.kind` 由发布者声明，启动器不嗅探、不按优先级猜测；`runtime.snapshot_sha256` 是发布者预置的哈希，包签名后不可变，运行时生成的哈希另记在 `state/runtime.json`。
