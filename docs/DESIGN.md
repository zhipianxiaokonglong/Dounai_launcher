# 重构设计

启动器 v2 的设计决策与行为约束。角色枚举、manifest 字段、状态 schema、端口与契约探测路径以 [contracts/README.md](../contracts/README.md) 为单一真源。本文件不重复字段表，只写定下这些字段的理由，以及代码要遵守的规则。面向用户的信任披露见 [SECURITY.md](SECURITY.md)。

## 1. 结论

沿用 Rust 与 Tauri 2，抽出不依赖 GUI 的 `launcher-core`，Tauri 层只做薄壳。重构在启动器单仓完成，三个上游不改代码。

依据有三条：

1. 环境管理、双源安装与进程生命周期都在 Rust 侧。换语言或换无 WebView 的 GUI 对这三块没有帮助，还会让现有下载器、安装事务与验签代码作废。
2. 现有 4000 余行引擎已有单元测试覆盖。`launcher-core` 独立后，CI 能跑真实断言，不必依赖图形环境。
3. 依赖来源由包内 `runtime.deps.kind` 声明，管理页改为顶层子 WebView。上游不必补 `uv.lock`，也不必放宽 CSP，跨仓依赖降为零。

`role` 直接沿用组装层 `DEFAULT_ENDPOINTS` 的 `input`、`llm`、`output` 键名，不需要翻译表。

## 2. 已定决策

| 决策 | 依据 |
|---|---|
| 启用 Tauri `unstable` feature | 同窗口子 WebView 是唯一不改上游 CSP 的内嵌路径。`admin-host` 薄层圈住 unstable API，升级时只改这一层。 |
| 信任根是用户确认的签名公钥 | 不设官方维护的审核名单，不需要长期运营的审核角色。下载源只负责传输，不承担授权语义。 |
| 安装包 `installMode: both`，并行交付便携 exe | 安装时可选当前用户或整机。`both` 必定索要 UAC，已接受；M5 必须实测并把行为写进 README 与安装说明。 |
| 本版不做能力沙箱 | `permissions` 在 v2 仍只作声明。启动器提供来源、完整性、契约兼容可验证与进程隔离，不提供权限限制。 |
| 角色是五值封闭枚举，编译期内嵌 | 远端动态新增角色等于绕过契约自检。未知 `role` 硬拒，不降级成 `auxiliary`。新增数据面角色需要同时改组装层的端口、事件转发与解析代码，本版不做。DexKit 仍以 `auxiliary` / `tooling` 登记，不扩枚举；启动器仅在展示、默认链路与端口/健康探测上把它当作第四个上游（工具层）。 |
| 官方不保留短名 | 所有 `module_id` 用 `namespace/name`。namespace 只是命名，“官方”标签只由内置 K1 指纹验通授予。 |
| 旧版保留数量用户可配，默认 3 | pinned 实例不计配额。`data_dir` 永不自动删除。清理只在新版成功激活后执行。 |
| K1、K5 与打包分发由发布方承担 | 两把密钥生成、catalog 签名与上传都在启动器仓内完成。模块包托管在 SourceForge 的 `dounai-releases` 项目。“官方”指发布通道，不表示五个上游作者背书。 |
| 仅 Windows 10 / 11 | Job Object、`CREATE_NO_WINDOW`、NSIS 钩子、WebView2 引导器与注册表元数据都是 Windows 专属。只抽进程 trait 覆盖不了这些差异，还会让文档看起来已支持跨平台。 |
| 不读取 v1 包格式 | v1 包从未打包分发。`schema_version: 2` 直接定死，不设读取层与过渡期。 |
| 离线只做单包导入，并支持本地目录 | 目录实例的源码随时可变，完整性语义与 zip 不同，按源码工作区处理。 |
| 第三方 `shell` 可以填槽 | 核查依据见 [contracts/README.md](../contracts/README.md) 的“第三方界面”一节。披露要求见 [SECURITY.md](SECURITY.md)。 |
| 环境引擎只用随包自带的 uv，固定 0.13.7 | 系统 uv 版本不可控。0.11.7 实测忽略 `UV_PYTHON_NO_REGISTRY`，0.13.7 实测生效。 |
| uv 缺失时按固定 URL 下载并校验 sha256 | 单一固定 URL 不引入 catalog，M2 的双源不受影响。2026-11-13 加了一条镜像兜底（GitHub 在目标机器不可达），顺序见 7.1。 |
| Python 只钉 3.12，补丁版本交给 uv | 钉具体补丁版会让预置的 uv 与下载清单一起过期。实际版本记在 `python_build_id`。 |

## 3. 选型依据

| 候选 | 结论 | 依据 |
|---|---|---|
| Rust + Tauri 2，启用 `unstable` | 选定 | 下载器、安装事务与验签代码可直接复用。 |
| Rust + egui / slint | 排除 | 无 WebView 时，模块管理页不能在启动器窗口内显示。 |
| Go + Wails | 不推荐 | Ed25519 验签、zip 事务与命令拆分需要重做，上游也难以评审。 |
| CLI + 系统浏览器 | 排除 | 管理页不在启动器窗口内。 |
| A + React / Vue | 推荐的前端子选项 | 现有 52 KB 原生 TS 与手写 CSS 没有组件化，引导与内嵌容器成本更高。 |

iframe 与独立窗口的取舍见 [ADMIN_UI.md](ADMIN_UI.md)。子 WebView 是顶层浏览上下文，不受 `frame-ancestors` 约束，三个上游不需要改 CSP。

三条 API 约束来自 Tauri 官方文档与 `docs.rs/tauri 2.12.4`：

1. `Window::add_child` 需要 `tauri` 的 `unstable` feature。M0 起在 `Cargo.toml` 固定 Tauri 小版本。
2. `add_child` 仅 desktop 可用。Windows 上在同步命令或事件处理器里创建会死锁，必须用 `spawn_blocking` 加独立线程。
3. 子 WebView 默认不随父窗口缩放。需要 `auto_resize()`，或由 UI 在 resize 时统一下发位置与尺寸。

## 4. 分层与平台边界

分层规则有四条：

1. `launcher-core` 不依赖 Tauri。纯 Rust，CI 里能跑真实单测与端到端测试，不启动窗口。
2. Tauri 命令面只校验参数、转换结果，不写业务逻辑。v1 的 `commands.rs` 已删除，M3 的 `commands_v2.rs` 按同一边界重写。
3. UI 只通过命令面访问 core，不直接读写文件系统。
4. `admin-host` 对外只暴露 `trait AdminHost { mount / unmount / reload }`，隔离 unstable API 的升级面。独立窗口保留为运行时 fallback。

Windows 专属代码圈进 `process/win` 单一模块边界。`launcher-core` 其余代码保持平台无关，不写跨平台 trait 的空壳。将来做跨平台时按这个边界替换。

说明：M0 之前的 17 处集成用例用 `if (!available) return` 空跑。core 独立后可以配真实断言门禁。

## 5. 分发形态与双根路径

每次 release 产出三个文件，共用同一版本号与同一份 `SHA256SUMS`：

| 产物 | 适用 | 要求 |
|---|---|---|
| NSIS 安装包 `DounaiLauncher_x.y.z_x64-setup.exe` | 绝大多数用户 | 挂 `installerHooks` 做卸载清理，自带 WebView2 引导器 |
| 便携 exe `dounai-launcher.exe` | 离线搬运、不想装机的环境 | 单文件，每次 release 一同产出并跑同一套冒烟断言 |
| `SHA256SUMS` | 双源分发 | 两个 exe 共用一份签名清单，避免便携版漂移 |

安装包预置 `bin/uv.exe`（由 `scripts/fetch-uv.py` 取、`bundle.resources` 落盘，见 7.1）。首次运行不依赖外网即可起步。卸载钩子在 `both` 模式下要识别 HKCU 与 HKLM 两套注册表位置。

`perMachine` 把二进制装到 `%ProgramFiles%`，普通用户对该目录没有写权限。托管 Python、venv、模块包、catalog 缓存与子进程日志都要写，所以程序根与数据根必须分开。

```
[程序根 install_root：只读]
  currentUser  -> %LOCALAPPDATA%\DounaiLauncher\
  perMachine   -> %ProgramFiles%\DounaiLauncher\
  便携版       -> dounai-launcher.exe 所在目录
  ├─ dounai-launcher.exe
  └─ bin\uv.exe

[数据根 data_root：可写，始终用户级]
  ├─ runtime\python\
  ├─ instances\<instance_key>\ （venvs\<generation>\ data\ logs\）
  ├─ state\
  └─ webview\
```

路径规则有四条：

1. 所有路径由 `launcher-core::paths` 一处计算。UI 与 Rust 都不自己拼字符串。
2. `paths` 由安装模式与便携标志共同初始化，结果写进 `state/install.json`。后续启动一律读取，不重新推断。v2.3 只有 `both` 一种安装模式分支，安装时选择落在 `install_mode`。

   `install.json` 的写入语义在 2026-11-13 扩成“**安装器优先写，启动器兜底补**”。M5 的安装器还没做，此前没有第二个写入者，`prepare_instance_env` 一读就是 `os error 2`，整条环境准备流程不可用。兜底逻辑在 `InstallState::ensure`，只碰 uv 三元组与两个根，四种情况：

   | 现状 | 行为 |
   |---|---|
   | 文件不存在 | 按本次运行的两个根与内置 uv 新建，并在设置页说明“已由启动器补写” |
   | 四项全部一致 | 不写盘（保持“写一次”的常态） |
   | 只差 uv 三元组（升级了随包 uv） | 只改 `uv_path` / `uv_sha256` / `uv_version`，两个根原样保留 |
   | 读不出来、版本不对或两个根不一致 | 先把旧文件备份成 `install.json.bak`，再重写 |

   最后一条是刻意的选择：`install.json` 是从可执行文件位置派生出来的事实，不是用户手写的数据。让文件缺失 brick 启动过程（窗口都出不来）换取“不覆盖”的纯度不值得，留 `.bak` 已足够事后追。设置页“install.json”一行会把补写原因原样显示出来，用户能看出“安装器没跑，是启动器兜的”。
3. `perMachine` 只放只读二进制。Python、venv、模块与状态每个 Windows 用户各一份，避免 ACL 问题与“一个用户装模块影响所有人”。
4. `UV_PYTHON_INSTALL_DIR` 与 `UV_CACHE_DIR` 都指向数据根。便携版优先 exe 同级，写探针失败再回退到 `%LOCALAPPDATA%`。

说明：`source-v1.schema.json` 与 `deps-v1.schema.json` 的 `instance_id` 都允许含 `/`。引擎先编码成不含路径分隔符的 key，再拼 `instances/` 与 `state/deps/` 下的目录名，不把斜杠当目录分隔符。落盘目录名用编码后的 key，不是逻辑标识本身。

警告：升级或切换安装模式时，先重建 venv。uv 明确说明更改 Python 安装位置不会自动反映到现有虚拟环境。`state` 要记 `install_mode`、`python_install_dir` 与 `python_build_id`，不一致时提示重建，不能让模块带着失效解释器启动。

体积预算分三层，每个里程碑实测一次：

| 层 | 指标 | 预算 |
|---|---|---|
| 交付物 | NSIS 安装包（含引导器） | ≤ 25 MB；便携 exe ≤ 15 MB |
| 常驻 | 启动器空闲内存与 CPU | 无任务时不得轮询忙等 |
| 一次性 | 首次下载量 | 下载页按包明示体积并允许改镜像，不静默下载 |

Python、venv、wheels 与模块包不计入交付物体积，但要在下载页与设置页写清楚。三个产物都过体积门禁，便携版不得跳过。

## 6. v1 代码处置结果

M3 结束时 v1 的进程管理、状态库与命令面已全部删除。下表记最终处置，保留的模块只服务现有 CI 测试与只读体检，不参与 v2 的命令处理与进程启动。

| 资产 | 处置 | 理由 |
|---|---|---|
| `runtime.rs` | 已删除 | 由 `process/win.rs` 的 Job Object 与 `lifecycle_runtime.rs` 的 watcher 取代 |
| `state.rs` 的 `StateStore` | 已删除 | 由 `state_v2.rs` 的 `AppStateV2` 与 `state/installed.json` 取代 |
| `commands.rs` 旧命令体 | 已删除 | 由 `commands_v2.rs` 的 21 个同名命令取代，另加 11 个 v2 命令 |
| `tests/` 六份 v1 集成测试 | 已删除 | 断言绑死 v1 状态格式，不再适用 |
| `install.rs` 安装事务 | 已删除 | 产品侧零调用；`fuzz_invariants` 已改压 `m2::package::{verify_zip, install_package}`，并补了一条“真实包落盘后目标目录外无产物”的正向用例 |
| `catalog.rs` 旧解析与白名单 | 已删除 | 不验签、可回退磁盘缓存，与“只认本次会话验签过的 doc”直接冲突；解析 fuzz 已改压 `CatalogDocument::parse` |
| `trust.rs` 二态策略 | 已删除 | 零调用；判级在 `core::m2::trust::classify`（A/B/C/D 四级） |
| `module_probe.rs` | 已删除 | 零调用；第三个手写 HTTP 客户端，管理页地址改由 `roles` 的规范端口拼 |
| `download.rs` / `http_client.rs` | 保留，接在线安装 | 断点续传、镜像回退与 sha256 校验仍在用；命令面收敛成 `install_from_catalog` 一条，不再暴露裸 `download_package` |
| `security.rs` / `signature.rs` | 保留重导出 | `fuzz_invariants` 与 `sign_real_manifests` 依赖；v2 验签走 `m2::manifest` 与 core `signature` |
| `core/src/admin_host.rs` | 保留 | M0 冻结契约，M4 的内嵌子 WebView 要用；当前只有独立窗口实现，删了等于让 M4 重新推一遍 |
| `src/manifest.ts` + `manifests/` | 已删除 | v1 schema（module_id 无 namespace），与实例的 v2 id 永不相等，查表恒落空；展示名与 `admin_ui` 改由 `list_instance_views` 提供 |
| `src/bundle.ts` + `bundles/` + 套装页 | 已删除 | 数据模型是 v1 的 module_id 列表，安装单位为 `module_id@variant`；“开始安装”一直是 disabled，删除后导航变五个视图 |
| `src/localinstall.ts` | 已删除 | base64 IPC 装包通道；v2 传路径由 Rust 读文件 |
| `env_probe.rs` | 保留 | 只读体检 |
| `bin/sign_manifests.rs` | 已删除，替换为 `pack.rs` 与 `sign_catalog.rs` | 原工具只签单个 JSON，无 `files` 清单、无打包，没有给 catalog 签名的工具 |
| `tauri.conf.json` | 分两步改 | `unstable` 与固定版本已在 M0 落到 `Cargo.toml`，升级检查清单见 [TAURI_UPGRADE.md](TAURI_UPGRADE.md)；`nsis.installMode`、`webviewInstallMode` 与 `installerHooks` 留 M5 |

`#[tauri::command]` 生成的辅助宏名是 crate 级全局的，同名命令无法在同一 crate 内存在两份。因此 M3.3 建好 v2 命令面后必须立即剥掉 v1 的命令宏，不能等删除阶段再切注册面。M3.4 完成删除，`ci.yml` 不用改：`--workspace --all-targets` 自动发现剩余测试，`fuzz_invariants` 与 `sign_real_manifests` 仍绿。

## 7. 子系统行为约束

### 7.1 环境引擎

环境引擎只用随包自带的 uv，固定 0.13.7。系统 PATH 里的 uv 不接管，版本失控会让注册表与离线验收失去意义。`env_probe.rs` 只保留只读体检。

**uv 三元组的唯一真源是 `core/src/env/bootstrap.rs` 的三个常量**：`UV_VERSION`、`UV_SHA256`、`UV_BYTES`。`install.json` 的 `uv_sha256` 由三个常量初始化，`locate_uv` 拿 `UV_SHA256` 比对每个候选文件，三者任何一处漂移都会让启动器把随包文件判成“被篡改”。升 uv 必须同时改常量、`src-tauri/bin/README.md` 与取数脚本里的哈希，`state_v2::tests::pinned_uv_hash_matches_the_staged_binary` 会在仓库里存在该文件时逐字节核对。

文件怎么走到 `bin/uv.exe` 分三段，缺一段就只剩联网兜底：

| 段 | 谁负责 | 落点 |
|---|---|---|
| 取数 | `scripts/fetch-uv.py`（校验 wheel 与 uv.exe 两层 sha256） | `src-tauri/bin/uv.exe`，不入库 |
| 开发/本地构建 | `build.rs` 的 `stage_bundled_uv`，大小没变就跳过 | `target/<profile>/bin/uv.exe`，与 exe 同级 |
| 安装包 | `tauri.conf.json` 的 `bundle.resources` 映射 `bin/uv.exe → bin/uv.exe` | `$INSTDIR/bin/uv.exe` |

`Paths::bundled_uv_path()` 只认“exe 同级的 `bin/uv.exe`”，所以前面两段只是把文件摆到安装后的同一位置，运行时的候选顺序不需要按环境分叉：程序根 → `install.json` 记录的位置 → 数据根下载副本。

缺文件时的补齐顺序是 `UV_DOWNLOAD_URLS`：GitHub release 资产优先，阿里云 PyPI 的 `uv-0.13.7-py3-none-win_amd64.whl` 兜底。加这个兜底不是锦上添花——目标机器上 `github.com` 实测超时 21 秒，只靠官方资产等于补不上。wheel 里 `uv.exe` 在 `uv-0.13.7.data/scripts/` 下，`extract_uv_exe` 按“任意层级下的 `uv.exe`”匹配，两种包布局共用一套解包。

“安装依赖”的联网默认值在 2026-11-13 由离线改成联网：首次装依赖必然要拉解释器与 wheel，离线默认等于按钮天生不可用。想强制离线仍可显式选择（模块菜单“安装依赖（离线）”），此时 `EnvOptions.offline` 为真，全程带 `--offline`。

托管 Python 装到数据根，固定 3.12，补丁版本由 uv 选当前最新版：

```
UV_PYTHON_INSTALL_DIR = <data_root>/runtime/python
UV_PYTHON_NO_REGISTRY = 1
UV_MANAGED_PYTHON     = 1
UV_PYTHON             = <托管 3.12 的 python.exe 绝对路径>
UV_CACHE_DIR          = <data_root>/runtime/uv-cache
uv python install 3.12 --install-dir <data_root>/runtime/python --no-registry --managed-python
```

注意：`UV_MANAGED_PYTHON` 与 `UV_PYTHON_PREFERENCE` 不能同时出现。uv 0.13.7 实测报 `the argument UV_MANAGED_PYTHON (environment variable) cannot be used with --python-preference`，因此只留 `UV_MANAGED_PYTHON`。只靠解释器偏好时，0.13.7 仍会选中系统里的 CPython 3.13，必须显式绑定 `UV_PYTHON`。`UV_PYTHON_NO_REGISTRY` 要 uv 0.11.8 起才生效，0.11.7 实测忽略该变量。

三个上游 `requires-python` 都是 `>=3.11`，现有 venv 实测都是 Python 3.12.0。托管 Python 不写注册表、不写 PATH、不污染系统 Python，卸载时整个 `runtime/` 目录可删。实际解释器标识由 `uv python list --only-installed` 读出，记为 `python_build_id`。切换安装模式或解释器变化后，`state/runtime.json` 里的值与当前 `Paths` 不一致，引擎报 `RootMismatch` 并要求重建 venv。

依赖来源按 manifest 的 `runtime.deps.kind` 分派，启动器不嗅探文件，也不按优先级猜测：

| kind | 解析 | 同步 |
|---|---|---|
| `uv_lock` | 直接用项目根的 `uv.lock`，缺失或声明成别的路径时报错，不自动 lock | `UV_PROJECT_ENVIRONMENT=<venv>` 加 `uv sync --frozen --no-install-project --no-dev`，离线重跑时追加 `--offline` |
| `requirements` | `uv pip compile <path> --generate-hashes --python <managed> -o <state lock>` | `uv pip sync <state lock> --python <venv_python> --require-hashes` |
| `pyproject` | 同上，输入换成 `pyproject.toml`，`--extra` 只取 `runtime.deps.extras` | 同上 |

注意：`uv sync` 不加 `--frozen` 时会在项目根生成 `uv.lock`。dir 实例的源码目录会被污染，M1 第 5 与第 6 条验收都会失败。`uv_lock` 分支不装项目自身，因此启动时启动器把包根下的 `src/` 前置进 `PYTHONPATH`（见 7.5）；flat 布局不加，`-m <pkg>` 本来就能从工作目录找到包。uv 没有参数可以指向别处的锁文件。引擎因此只收 `deps.path` 为 `uv.lock`。每次同步前还会复核项目根那份的内容哈希。在线首次同步允许联网取 wheel，`--offline` 只约束离线重跑。

三个上游都是 src layout，依赖同步不装项目自身。`PreparedEnv.env_vars` 在 `module_dir/src` 存在时注入 `PYTHONPATH`，让 `-m` 能找到包。

解析结果按内容哈希写成 `state/deps/<instance_key>/<sha256>.lock`，内容是钉死版本加哈希的 pinned snapshot。元数据按 [deps-v1](../contracts/deps-v1.schema.json) 写进同名 `.json`。引擎把两者写进自己的 `state/`，不写回模块目录。文件写入后永不改写，`state/runtime.json` 是唯一的提交点。`runtime.json` 引用的 generation 必须先落盘，因此任何一步崩溃都不会留下锁新、哈希旧。残留 generation 的清理由旧版保留策略处理。

venv 也按 generation 分目录，路径是 `instances/<instance_key>/venvs/<sha 前 16 位>/`。新建时先落在同级 `.staging` 目录。`uv venv`、依赖同步与离线 dry-run 全部通过后，才 rename 成正式目录。失败只删 `.staging`，旧 generation 的 venv 保持原样。`runtime.json` 切换前，没有任何正式目录会被改写。

`prepare_instance` 按 `source_kind` 处理快照。zip 包的签名 manifest 若声明了 `runtime.snapshot_sha256`，就必须与解析结果一致，不符报 `SnapshotMismatch` 并硬拒。**没声明则放行**，把这次的快照记成“未锚定”（`runtime.json` 的 `snapshot_pinned = false`），界面在实例行上标一枚“快照未锚定”。

为什么缺字段不再硬拒：`kind = uv_lock` 的包，锚点就是签名包内那份 `uv.lock`——zip 的 sha256 在装包时验过，同步前引擎还会再比对一次项目根 `uv.lock` 与解析结果。发布者再写一个 `snapshot_sha256` 只是重复。真实发布的三包都不写这个字段，按旧口径硬拒等于所有在线安装都装不了依赖。`requirements` / `pyproject` 的 zip 包仍在本地解析，没有 pinned 时同理降级为未锚定，并在卡片上提示“重装可恢复锚定”。

dir 允许重解析，哈希变化写进 `runtime.json` 的 `snapshot_change`，由 M4 提示重新确认。运行时生成的哈希不写回包内。

装包路径必须调用 `prepare_instance_with`，由 M2 从 installed.json 填 `source_kind`。默认入口 `prepare_instance` 用 `EnvOptions::default()`，按 dir 处理；zip 实例走默认入口不会锚定 pinned 哈希。

每次 `prepare_instance` 在同步后追加一次离线 dry-run 复核。哈希变化时报 `SnapshotMismatch`，不静默重建，也不回退联网。`verify_instance` 只读状态、比对哈希与安装根，不启动任何子进程。缓存缺 wheels 时报 `OfflineCacheMiss`。

界面把“装依赖”当独立一步，不只是启动失败后的一句报错。`list_instance_views` 带 `prepared`（对数据面实例调 `verify_instance` 探真实 venv，shell 角色恒真），未就绪时实例行的主按钮是“安装依赖”，`startOne` 也会先补这一步再启动。启动本身不重跑 prepare：装包与装依赖都是长任务，塞进启动会让“点一下就能跑”变成不可预期的等待，失败也分不清是环境问题还是代码问题。`start_all`、`stop_all`、`restart_instance`、`prepare_instance_env`、`switch_active` 一律走阻塞池——这些都是秒级到分钟级的等待，放主线程会把窗口冻住。

警告：断网重跑必须全程带 `--offline`。只把 `UV_OFFLINE` 当可选项，验收会失败。

`optional-dependencies` 必须显式选择。三家上游都有 `dev`，`Dounai_input` 另有 `keyring` 与 `local-asr`。`runtime.extras` 默认 `[]`，不默认安装 dev。

说明：v1 把“三上游补 `uv.lock`”列为 M0 阻塞项。v2 改为可选项。有 lock 更严格，没有也能运行。

### 7.2 catalog 与密钥

模块包由发布方生成，托管在 SourceForge 的 `dounai-releases` 项目，地址 `https://sourceforge.net/projects/dounai-releases/files/`。是否在 GitHub Releases 同步一份索引尚未确定；catalog 的 `sources` 数组已能声明多个源，加源不需要改代码。

启动器选一源拉索引、验签、按 URL 下包、验包哈希，不需要理解发布平台的 API。

已知约束：GitHub REST API 未认证时每小时每 IP 限 60 次，不能每次启动查 `/releases/latest`；asset 会重定向，白名单要覆盖目标域名。SourceForge 的下载域现在**每一跳都是 302**：`master.dl`/`downloads.sourceforge.net` 跳 `xxx.dl.sourceforge.net`，没有稳定 host。处理方式是“逐跳跟随 + 每跳都校验域名后缀”，上限 5 跳，任何一跳落在白名单外立即中止；最终仍以 sha256 为准。实现见 `m2_http.rs` 与 `http_client.rs`：两处都必须手动跟跳，用 reqwest 的自动跟随会因为看不到中间跳而绕过白名单。当前确定使用 SourceForge，GitHub 适配器保留为第二源但目录未上传。

`SourceAdapter` 按源注册，官方两源内置，第三方源由用户在“下载”页显式添加后生效。添加源必须同时登记该源的 catalog 签名公钥——**信任一个下载位置与信任一个发布者是两件事，前者不能顺带变成后者**。接口与不变式见 [contracts/source-adapter-v1.md](../contracts/source-adapter-v1.md)。

**M8 已完成（2026-11-14）**：源注册表是 `state/sources.json`，schema 见 [contracts/sources-v1.schema.json](../contracts/sources-v1.schema.json)。每个源条目自带 `catalog_fingerprint`、独立的 `sequence` / `expires` 与自己的域名白名单。添加源是原子操作：URL + 公钥 → 展示完整 SHA-256 指纹 → 确认框（默认焦点在“取消”）→ 公钥写入源条目并绑定该指纹 → 源启用。验签公钥只认本地注册表，**不采信 catalog 自述的 `signature.pubkey`**；未登记公钥签的 catalog 一律硬拒，界面没有“仍然继续”。

这把公钥与包签名公钥在存储和判定上物理隔离：catalog 公钥只存在 `sources.json`，验 catalog 的代码只查这张表；`state/trust.json`、`TrustedKey` 与 `is_trusted()` 一行未改，包的四级判定读不到这把钥匙。理由是 `is_trusted(fp)` 同时查 `builtin` 与 `trusted` 且不看 `purpose`（`KeyPurpose` 只用于 `BuiltinKey`），若把源的 catalog 公钥按 `confirm_trusted_key` 写进 `trust.json`，同一个指纹会命中包判定的 A 类“已信任发布者”——等于给用户信任一个下载位置的同时，顺手信任了该发布者签的任意包。

留了一条已知限制：内置 K5 标着 `catalog_signing`，却也在 `is_trusted` 的查询表里，理论上同一把钥匙签的包也会判 A 类。K5 私钥离线保管且不用于签包，这条判定链属 M2，M8 不动，按已知限制披露。

catalog 用 K5 签名，签的是索引、版本单调性与新鲜度。K1 只用于签官方 zip 包。社区源用自己的钥匙签自己的 catalog，官方 K5 继续只服务官方源。

包序列 `package_seq` 的语义与目录序号、模块版本分开。目录序号按源判 catalog 新鲜度；模块版本按发布者、模块、变体比较 SemVer；包序列只在同一模块版本内比较。模块版本变化时序列从 1 重新起算，同版本重打包必须升序列。包内 manifest 与 catalog 条目都写这一字段，安装时两边必须相等；同一身份、同一序列但哈希不同的条目按身份碰撞硬拒。实例键加入模块版本，不同版本并存，新版本不抢 active 槽。

两钥分离修掉一处自证漏洞。共用一把钥匙时，K1 泄露后攻击者能签一份不含 `revoked` 的 catalog。`revoked` 撤不掉同一把密钥签出的旧 catalog。

轮换路径有两条：

1. K1 泄露时，用 K5 签 catalog，把 K1 指纹列入 `revoked`。
2. K5 泄露时，靠不超过 7 天的 `expires` 限制窗口，加带外公告与强制升级 exe。

警告：两条路径都必须有带外撤销，即公告加新版启动器内嵌新公钥。catalog 的 `revoked` 不能单独承担撤销。内置公钥由新版启动器写死禁用，不声称 catalog 能单独撤销。

私钥离线保管，不进 CI 变量、不入库。GitHub token 只允许用户在设置里自填，绝不内置。

K1 与 K5 均已于 2026-11-13 生成并内置，规程见 [SIGNING.md](SIGNING.md)。

远程分发已于 2026-11-13 接通，分发流程在 M8 后固定为：

```
下载视图（左侧导航 →“下载”）
  ① refresh_catalog()                按 sources.json 里已启用的源集合拉，无会话级 URL
       官方主源与镜像：二选一，同一 sequence/expires 组
       社区源：各自独立验签、各自裁决，失败不影响其它源
  ② install_from_catalog(entry_key, confirm)
       entry_key 由用户点选的那一行决定，跨源同名不做隐式优选
       按该条目所属源取 sources → 逐条 validate_download_url → download（断点续传/重试/哈希）
       大小与目录声明比对 → commit_install（同一条本地包安装链路）
  ③ 需要确认的 B/C 类包由 Rust 拒绝并说明原因，界面把同一按钮改成“确认并安装”再带 true 重试
  ④ 装完只读会话缓存刷新状态（catalog_cache），不重发网络请求
```

会话级 URL 参数已删除。这个参数是一条绕过源注册表的通道：能从白名单外的主机拉 catalog，且绕过按源验签。

三处用的是**同一个** sha256 与 size：目录条目、下载校验、安装校验。界面不负责判断可信，只负责把用户的决定回传。下载到的包落在 `<data_root>/downloads/<module_id_>@<variant>.zip`，重装与离线排障可以直接复用。

catalog 有效期上限 7 天，过期后 `refresh_catalog` 会返回不可用并说明原因，不会把过期目录当成功结果展示；回退只允许回退**本次会话内已验签过**的 doc。

出网白名单不再有全局兜底列表，由已启用源的域名逐个派生。为空即不发起任何远程请求。

### 7.3 包信任

zip 根下放 `manifest.json` 与模块文件。签名放 manifest 的 `signature` 段，不另加 `.sig` 文件，避免签名与内容脱钩。manifest 不写 `instance_id`，否则同一个 zip 装不了第二次。签名原文、密钥格式与打包命令见 [SIGNING.md](SIGNING.md)。

`signature.rs::canonical_payload` 签的是剔除 `signature` 后的整份 manifest。`files` 清单在覆盖内，逐文件哈希覆盖实际字节，执行文件因此被间接签上。这修掉了 v1“只签元数据、执行文件无绑定”的问题，验签算法不改。

签名段必须带 32 字节 `pubkey`。Ed25519 的 `verify` 只返回布尔值，分不开“包完整但公钥未登记”与“包被篡改”。判定顺序固定：

1. 用 `signature.pubkey` 验签。验通表示包完整，且由这把钥匙签发。
2. 算该公钥的 SHA-256 指纹，查信任列表。
3. `signature.pubkey` 自己验不通时硬拒，不给确认入口。

`key_id` 与 `publisher.name` 只作展示。指纹一律从签名公钥字节推出，不让包自述。信任判定因此从 v1 的“遍历已配公钥验签”（`trust.rs`，已删除）改成“包内公钥验签加指纹白名单”（`core::m2::trust`）。四级结果的分流见 [SECURITY.md](SECURITY.md) 的安全边界。

安装顺序如下：

1. 校验 catalog 的 `sha256(zip)`。本地 zip 导入时该哈希由启动器自己算，只防传输损坏。
2. 用 `peek_manifest_from_zip` 读 manifest，不落盘。
3. 判定信任结果。需确认的走确认框，硬拒的立即终止。
4. 解压到 staging。保留现有两遍路径与符号链接检查，补解压前按 zip 元数据算总大小上限。
5. 逐文件核 `files` 哈希。多一个、少一个、不符都回滚。路径统一用 `/`，禁 `..`、绝对路径、反斜杠与 Windows 保留名；点开头的文件名（`.gitignore`、`.env.example`）允许，因为上游仓库普遍带这类开发配置，禁掉只会让打包方在装包时才收到报错。这条规则只有一份：`core::m2::manifest::validate_relative_path`，`pack` 工具的 `safe_package_path` 直接调用这个校验函数，打包与安装不会各判一套。
6. 提交事务。启动前再核入口文件哈希，堵住验签与 spawn 之间的 TOCTOU。

`files` 只为 zip 发布包服务，由 `pack` 工具生成。目录实例不校验 `files`，也不参与信任判定。字段在 manifest v2 里一律存在，目录实例可用空对象，这样两种来源共用一份 schema。

两个包外锚补的是包内签名自证不了的两件事：

- **签名剥离**。攻击者删掉 `signature.value` 就能把“已信任”降成“未验证”。三道防线：catalog 对该版本声明 `signature_required` 与 `expected_signer_fp`；`installed.json` 记住每个实例的判定结果与发布者指纹，更新时“曾签名 → 现无签名”或指纹变化都硬拒；首次本地导入允许粘贴期望签名者指纹，填写后不符或无签名直接硬拒。
- **新鲜度**。包内签名不证明这是最新版，旧版合法签名包可以重放。TUF 规范把这类攻击叫 rollback 与 freeze，靠单调版本号加元数据过期时间防御。catalog 保留 `version` 单调、`expires`、`min_version` 与 `revoked`，本地记 `last_seen_version`。

注意：首次本地导入时，前两道防线都还不生效。删掉签名段的官方包可能被确认安装，用户不知道期望指纹时无法根除。UI 必须明示这个窗口，披露见 [SECURITY.md](SECURITY.md)。

公钥管理写在 `state/trust.json`。用户粘贴 base64 公钥或导入文件，确认前展示完整 SHA-256 指纹。撤销立即生效：已装实例不卸载，但标记“发布者已不再受信任”并禁止自动更新。

### 7.4 标识与多实例

四层标识的判据是：两个包能同时装、能互相切换，就是不同变体或不同实例；一个应该替换另一个，就是不同版本。

`version` 只在同发布者指纹、`module_id`、`variant` 内比较。跨变体、跨 `module_id`、跨发布者一律不比，否则第三方写个 `99.0.0` 就能永远显示“有更新”。`variant` 默认 `stable`，禁止把变体塞进版本串。

目录、venv、`data_dir`、日志、端口、进程句柄与信任记录全按 `instance_id` 索引。`active[role] = instance_id` 的设计口径是停旧实例、起新实例并占规范端口、做 health 与契约自检、提交，任一步失败回滚到旧实例。

`switch_active` 现在按同一口径执行事务：先停上一个实例，再在规范端口拉起目标实例，等健康与契约两项探测都通过后提交槽位，失败按 `rollback_steps` 停掉候选实例、重新拉起旧实例并如实报告。目标服务若由外部进程提供，切换直接拒绝——启动器既验不了契约，也无法在失败时回滚。[ROADMAP.md](ROADMAP.md) M2 第 9 条关闭。

第三方实例与目录实例都不能自动成为 active，用户显式切换才允许。默认各实例数据隔离，“共享会话数据用于对比”列为显式高级选项，SQLite 并发写会冲突。

**空槽补位。** 槽空着不是一种可用状态：非 active 实例一律跑 `18101` 起的备用端口，而组装层只认 8101-8103，装完也用不起来。真机上三个模块的 `active` 全是 `{}`，界面显示一切正常，三个角色一条都连不上。`InstalledState::fill_vacant_active` 统一处理这件事，四处调用：安装（在线目录、本地 zip）把刚装的实例顶上，导入本地目录同样（用户亲手指定的目录等于一次显式指名，C 类也放行），卸载或解除登记时若卸掉的是 active 就按 `instance_id` 字典序补一个，启动器启动时对 `input`/`llm`/`output` 各扫一次把历史遗留的空槽修好——不加这最后一条，升级上来的实例表要再装一遍才会正。槽已占用时什么都不做，新实例退居备用，由用户在卡片菜单里切。C 类签名包不自动上位：装 B/C 类包时的确认针对“安装”，不是“让它接管链路”。补位失败只当没补上，不影响安装结果本身。

旧版保留以 `state/retention.json` 的 `keep_versions` 为准，默认 3，设为 0 表示不保留。清理只删包文件、venv 与日志，且只在新版成功激活后异步执行。正在运行的非 active 实例跳过。

警告：`data_dir` 与用户源码目录永远不在自动清理范围内，只标记孤儿并提供手动入口。`purge` 一律先按拓扑逆序停掉自己拉起的进程再删目录；外部实例停不掉，跳过并在结果里如实报告。

### 7.5 生命周期

M3 已按 role 拓扑启动、Job Object 托管与异步探测重写生命周期。启动器事件（拉起、退出码、探测结果）写进每实例的 `logs/` 并按 2 MiB × 3 份轮转；子进程 stdout 与 stderr 仍默认丢弃，只有显式设置 `DOUNAI_LOG_CHILD_OUTPUT=1` 才接管管道，M4 把这个开关交给界面。

| v1 问题 | M3 对应的代码 |
|---|---|
| `ORDER` 常量写死四个 id | `startup_order` 读 `roles-v1.json` 的 `depends_on` 做拓扑排序，环与缺依赖报错 |
| 只在 `view()` 时 `try_wait` | 每实例一个 exit watcher，进程退出即更新状态并发 `lifecycle-changed` |
| 同步 `sleep` 阻塞命令线程 | 长轮询的 health 与契约探测跑后台任务；启动前另有一次 600 ms 上限的短探，用来识别外部已运行的服务 |
| 启动无互斥 | `Supervisor` 的 `start_lock` 包住 `begin_start` 到进程登记 |
| 无 Job Object，靠 `taskkill` 兜底 | Job Object 的 kill-on-close 加 `CREATE_NO_WINDOW`，优雅退出超时再 kill |
| 不记子进程 stdout | 启动器事件默认落盘并按大小轮转；子进程输出由设置页/日志页的开关显式打开（`state/diagnostics.json`，环境变量可临时覆盖） |

**端点清单（`state/endpoints.json`）**：启动器是上游端点的唯一写入方，总装层 Dounai 只读。清单形状为 `{ schema_version: 1, generated_at, endpoints }`，`endpoints` 只允许 `input` / `llm` / `output` / `dexkit` 四个键，值是 `http://127.0.0.1:<port>/`（末尾带斜杠的服务根）。`input` / `llm` / `output` 取各自 active 实例的规范端口（槽位为空时不写该项，让总装层保留默认值）；`dexkit` 取 `module_id` 末段为 `dexkit` 的 auxiliary 实例分到的端口——同时识别官方 `dounai/dexkit` 与本地目录 `local/dexkit`；DexKit 是第四个上游，多个 DexKit 实例按 `instance_id` 字典序取首个占规范端口 8104，其余实例与其他 auxiliary 仍从 18101 起分配备用端口。启动 DexKit 时按 `http://127.0.0.1:<port>/v1/health` 做健康探测，视图里首个 DexKit 显示为“当前实例”。展示与默认链路按 输入 → 模型 → 输出 → DexKit（工具层）→ 总装 → 其他旁路 排列；端点只按实例表计算，不看进程是否在跑。启动器在启动时、安装/卸载、登记/解除本地目录、切换 active 与每次启动实例前刷新清单；启动与空槽补位阶段的写入失败只记日志，其余操作命令的刷新失败向调用方报错。启动 shell 实例时把清单路径通过环境变量 `DOUNAI_ENDPOINTS_FILE` 注入子进程，其余角色不注入。

第三方模块、目录实例与官方模块走同一状态机。卸载先检查实例是否运行，运行中直接拒绝；`remove_files` 时清掉 zip 实例的包目录、venv 与日志，dir 实例的源码目录永不删除，`data_dir` 不自动清理。凡写 venv 与删目录的路径共用同一把实例级互斥锁，同一实例的并发准备不会互相删除 `.staging`。目录实例启动前调 `observe_source` 与 `require_confirmed`，源码变更未确认时不自启。

<!-- stc-disable-next-line: 下一行含 M6 产品术语，STC G6 判为套话属误报 -->
### 链路编排（M6）

<!-- stc-disable-next-line: 下一行含 M6 产品术语，STC G6 判为套话属误报 -->
链路是用户自己排的一组实例，存在 `state/chains.json`，只记 `{ id, name, steps[] }` 与两个时间戳。`steps` 用 `instance_id`：同一模块可以有 primary 与 standby 两个实例，写 `module_id` 指不到具体那一个。默认链路不写这个文件，每次启动时从“当前 active 实例 + `roles-v1.json` 拓扑”现算，装一个实例不用同步改第二份表。同角色只取 active 那一个，`active_instances_only` 在拓扑排序前先筛掉被替换的备用实例，否则切换 active 后一键启动会把刚停掉的旧实例又拉起来。没有 active 槽的总装与辅助角色、以及槽位指向已卸载实例的角色保留全部候选，避免整层消失。运行进度也不落盘，只在内存与 `chain-progress` 事件里。

<!-- stc-disable-next-line: 下一行含 M6 产品术语，STC G6 判为套话属误报 -->
`start_all` 就是启动默认链路，返回 `ChainRunResult`，与自定义链路共用 `run_chain`。一轮批量提交，步骤之间不插等待点：健康与契约探测仍由 M3 的后台线程收敛，链路只看 spawn 的同步结论。端口按整张实例表一次分配，`start_lock` 仍把实际 spawn 串起来——“同时启动”去掉的是等待，不是把 N 个进程并行拉起。

单步失败不中止整轮。悬空引用与依赖未准备由 `precheck_step` 判掉，该步标 `dangling` / `blocked` 并跳过，其余照常提交；实例卸载不回写 `chains.json`，卡片显示“缺 N 项”，要删那一步得用户自己点。预探到端口上已有外部健康服务算通过，标 `external`，但外部服务不算启动器托管的进程，所以 `only_started` 的回滚停止不会去停外部服务。

`stop_chain` 按 steps 逆序，保留原步骤编号，单步失败不阻断后续。`stop_all` 语义没变，仍是全局逆序停全部托管实例。

界面在导航第三项。命令返回时状态点还没定：进程起来几秒后才失败属异步事件，`lifecycle-changed` 会把 `Failed` 回填到对应那一步。原验收 2 的“停在那一步”因此降级为“定位到那一步”，卡片指出第几步、哪个实例、什么原因，但不会因为中间一步坏掉就不启动后面的。

### 日志与日志页

日志分两类，同格式轮转，都带 UTC 时间戳、超过 2 MiB 轮转、保留 3 份。模块日志落在 `<数据根>/instances/<key>/logs/`，记进程拉起、退出、探测与装依赖的阶段细节；启动器日志落在 `<数据根>/logs/`，记装依赖、切换 active、安装、卸载、登记与刷新目录的操作摘要。两类都写开始与结果，成功失败都留痕——漏掉任意一行，排查时都会把“还在跑”误判成“卡住”。

日志页用伪实例 id `__launcher__` 读启动器日志，与真实实例 id 不会相撞。三个日志命令（读取、列文件、打开目录）统一经 `logs_dir_for` 映射这个 id 到数据根，其他 id 仍走实例目录；前端传不进任意路径，否则打开目录就成了通用入口。启动器日志只记启动器自己的操作，不含模块子进程输出；日志页选中这一项时会自动隐藏子进程输出开关。

读取有两条路径：`read_instance_logs` 不给文件名时跨文件回读最近 300 行、最多 256 KiB；给了文件名只读那一份的尾部，名字必须先过 `is_safe_log_name`（单段、只允许字母数字与 `._-`、扩展名 `.log`），因为文件名是从界面回传的。`list_instance_logs` 给出保留窗口内的文件清单（名字、大小、修改时间、是否最新），界面据此把“共 N 份”变成可选的历史文件。

日志页是“工具条 + 全宽日志”的单栏布局，不是左右分栏：日志行本身很长，分栏会把等宽内容挤到半屏，一屏看不到 20 行。实例与历史文件都收进下拉，水平空间全部给行区域。

- **行结构**：每个 `.logline` 是独立网格（行号 / 本地时间 / 来源 / 正文），四列定宽，换行时列位置仍然一致。今天的行只显示 `HH:MM:SS`，跨天补 `MM-DD`，避免“昨天 23:59”被当成刚才。时间、来源弱化成次要色，正文吃满剩余宽度。
- **级别**：`error / warn / ok / info` 由行内容判定，同时决定左侧 2px 色条与正文颜色。判级顺序是错误优先——`failed to warn` 这类行同时命中多组，漏报错误比多报代价高。规则抽在 `src/ui/loglines.ts`，有单测钉住，包括中文“启动失败 / 超时”。
- **过滤与搜索**：都在前端做。后端一次给 300 行尾部，改条件不该再走一次 IO。搜索命中用 `<mark>` 高亮，替换发生在 `esc()` 之后、匹配串也先转义，用户输入不会被当成 HTML。
- **自动刷新**：2 秒一次，只重绘行区域，不动工具条，输入焦点不丢。切页时由 `disposeLogs` 停掉定时器，不在后台空读磁盘。用户往上翻过之后不再强制贴底（`stickToBottom` 由滚动位置推出）。
- **子进程输出开关**：日志页的 chip 与设置页的“诊断”分组是同一个开关，落盘在 `state/diagnostics.json`。只影响之后拉起的实例——改管道要重启进程，会打断正在用的模块，界面明说“重启后生效”，不偷偷重启。初始值可由 `DOUNAI_LOG_CHILD_OUTPUT` 覆盖，排障时不必先进设置页。
- **空态与失败态**：没有日志时给“开启子进程输出”与“打开日志目录”两个真入口，并写出日志目录绝对路径；读过但被过滤空时提示“当前 N 行都不满足条件”，与“一份都没有”区分开。

启动前短探按 roles 的 health 路径对分配到的端口发一次请求，不通就走正常启动。探通时把实例记进 `Supervisor.external`，快照合成 `Running` 加 `Healthy`、`pid` 为 null，不拉起第二个进程。`running()` 只数自己托管的进程；停止、重启、卸载、解除登记与清包目录对外部实例一律明确拒绝，管理页允许打开。标记只在内存里，下次启动前重探，探不通即清除。

标记有两个来源：用户点“启动”时的启动前短探，以及采样线程每 2 秒的方向相反的发现——对既不在进程表里、也还没标外部、且未停用的实例按分配端口各探一次，探通即标成外部运行。少了后一条，用户在启动器之外手工把模块跑起来时界面一动不动，只能靠点一次“启动”才能认出来。发现用 600 ms 预算而不是 1200 ms：这类探测是轮询不是启动门禁，端口没人监听时本机连接立即被拒，只有“端口开着但不响应”才会吃满超时，把采样的节拍拖长。正在 `Starting` 与 `Stopping` 的实例跳过，那几毫秒里端口上短暂出现的监听者可能就是启动器自己的进程，抢在这个空档标成外部会连带丢掉停止权。`health: null` 的角色（组装层 shell）没有可探的门禁，外部拉起的这类实例发现不了，仍要用户点一次“启动”来认领。

探测请求一律带 `Connection: close` 并读掉响应体（最多 8 KiB）。只要状态码就丢连接，等于在服务端还在写的时候关 socket，对端会吃到 RST；uvicorn 在 Windows 的 Proactor 事件循环上把 RST 记成未捕获异常，会往自己控制台打一整段栈。外部实例是用户在自己终端里跑起来的，那段栈直接刷在用户眼前，看起来像启动器把服务弄崩了。让服务端先收尾，谁都不必吃 RST。

启动后的健康探测按 `roles` 的 `startup_timeout_ms` 定预算（`input` 60 秒、`llm` 与 `output` 90 秒），不再用固定的 4 秒。冷启动要加载解释器与全部 import，Python 服务十几秒才有第一个监听是常态，用单次请求超时当启动预算会在服务真正起来之前就判失败——真机上表现为“点启动报失败，六秒后 health 已是 200”。探测间隔前 5 秒用 50 ms、之后降到 400 ms：冷启动窗口里抓得紧，长预算下又不至于每分钟发上千个请求。

预算用尽只判“没起来”，不杀进程。快照保留 `pid`、阶段记 `failed`、`last_error` 写明超时秒数，界面把这类实例显示成“启动超时”而不是“启动失败”，并按“进程还在”给“停止”按钮。`Supervisor::owns` 与 `LifecycleState::mark_recovered` 补上另一条路径：再点启动时若发现自己托管的进程其实已经健康，就把状态从 `failed` 收回到 `running`（`contract` 保持 `not_checked`，只确认了 health），不再拉起第二个；仍不健康则明确要求先停止。`mark_external` 也加了守卫：自己持有进程时绝不标成“外部启动”，否则会连停止权一起丢掉。

启动后进程常常几秒内自行退出，最常见的两个原因都已在本轮修掉：

- **包自身没装进 venv。** `uv sync` 带 `--no-install-project`（见 7.1），`python -m <pkg>` 只能从工作目录找包，`src/<pkg>` 布局的包必然报 `No module named <pkg>` 后退出（退出码 1，界面只看到“启动失败”）。启动器现在把 `<包根>/src` 前置进 `PYTHONPATH`；flat 布局不加，避免包根遮蔽标准库同名模块。manifest 自己设了 `PYTHONPATH` 就拼在原值前面。
- **备用端口撞车。** 备用端口按整张实例表顺序分配，只拿当前实例算的话每个非 active 实例都会分到 `18101`，第二个启动的直接绑不上端口退出（真机日志里是 `exited code=3`）。单实例启动、一键启动与实例视图现在都用同一份全集，每个实例拿到不同端口。

`Supervisor::owns` 也改成看进程存活而不是看进程表里有没有键。`--no-install-project` 之类的早退不会留下句柄，但任何一次“启动即退出”都会：watcher 只更新状态、不清进程表，`owns` 于是永远为真，用户再点启动被回“进程还在运行，先点停止”，而快照里 `pid` 已被清成 null，界面只给“启动”——真机上就是这个死循环。现在 `owns` 用 `try_wait` 复核，dead 句柄就地摘掉；`stop` 也先看存活，不再对一个早已结束的进程报“停止失败”；一键停止额外收掉“判超时但进程还活着”的实例。

探测线程同样会提前收工：watcher 清空子进程槽之后，探测不再跑满预算（真机上崩溃的实例白白污染了 90 秒日志与一次 `health=Unhealthy`）。

前端的事件委托改为幂等：容器（页头、正文）是常驻的，`bindActions` 重复调用只替换 action 表、不再叠加监听器。此前每次状态刷新都 `addEventListener`，一次点击会触发 N 个处理函数——真机日志里一条启动命令打了四行 `start`，三个回“实例已在启动中”，就是这个原因。启动、停止、重启另有按实例的在途标记，一键启停共用一个闸门，避免双击重复发请求。

`origin/main` 在 2026-11-12 推了四个修复提交。v2 取其中四项：

- 外部运行态识别。
- 管理窗口注入清理。
- 环境体检的显存与盘符修正。
- CI 前端依赖审计。

空白 CMD 窗口一项 M3.2 已有 `CREATE_NO_WINDOW`，不重复移植。

分类越权修复没有移植。v2 命令面不读 `category` 判权限，也没有“core 不可卸载”这条约束。这是契约层差异，另行定口径。门禁与未实测项见 [TESTING.md](TESTING.md)。

### 资源占用采样（M7）

采样器在 `src-tauri/src/usage.rs`，Win32 读取在 `process/win.rs`，2026-11-15 提交到 `refactor/launcher-v2`。命令 `instance_usage` 只读内存快照，事件 `usage-updated` 每 2 秒推一次全量。

数据源是每个实例自己的 Job Object，也就是 M3 用来强杀兜底的那个，不是 parent-pid 猜出来的进程树。`QueryInformationJobObject(JobObjectBasicProcessIdList)` 列出 Job 里全部 pid（含孙子进程），逐 pid 用 `GetProcessTimes` 差分算 CPU、`GetProcessMemoryInfo` 取工作集后求和。两个 API 要的权限只有 `PROCESS_QUERY_LIMITED_INFORMATION`，不开 `PROCESS_VM_READ`，读不到目标进程的内存内容。

三条口径：

- **CPU 除以逻辑核数**，落 0–100%，与任务管理器一致。`GetProcessTimes` 给的是启动以来的累积值，CPU 只能是两次采样之差除以墙钟；首轮没有基准，返回 `None`，界面写 `—`。
- **内存是工作集**，含共享页。原计划写“私有工作集”，但 `PROCESS_MEMORY_COUNTERS_EX.PrivateUsage` 是私有提交字节。真正的私有工作集要 `QueryWorkingSetEx` 逐页查，每轮几十次系统调用不划算。列名因此是“内存”，tooltip 注明口径。
- **进程数是 Job 的 pid 列表长度**，不是只数根进程。

每实例留 60 点（2 分钟），只在内存里，不落盘。停止或卸载时连历史一起删（`stop` 调 `forget`）：留着上一轮的读数，界面就会把旧值当成当前占用。没有实例运行时采样线程每 2 秒空醒一次，不调任何 Win32。

采样表与 `Supervisor::processes` 不共用一把锁。`stop` 持那把锁跑 `taskkill`，最长 3 秒；采样线程先拷 id 再逐个取读数，避免整轮被一次停止挡住。读不到单个 pid 就跳过这一个，不让整轮失败。

**外部启动的实例采不到**：`external` 快照没有 pid，也没有 Job。界面显示 `—` 并写明原因，不退化成 0。路线图原写的“退回按 pid 单进程采样”在外部实例上不成立。

外部进程退出时没有任何事件能通知启动器，所以采样线程每 2 秒顺带按 `roles` 的 health 路径探一次活。连续两轮探不到才摘掉标记并推一次“未运行”，单次超时可能只是服务正忙。摘标记后的推送不能靠“读当前快照”：外部实例常常从未被启动器托管，状态机里查无此人，快照是 `None`，通用 `emit_snapshot` 会直接返回，后端已经摘了标记、前端却收不到事件。取不到快照时显式推一条 `Stopped` 事件，界面才会真正刷新。

### 关闭窗口与系统托盘

启动器不只是拉起进程：启动器在运行期持有每个实例的 Job Object。因此关闭窗口和退出进程是两件事，不能按 Windows 的默认习惯处理。

`state/close-behavior.json` 存用户的选择，三个取值：

- `tray`（默认）：窗口隐藏，进程不退，实例继续跑。托盘图标双击可叫回窗口。
- `quit`：先 `stop_all` 再退出进程。
- `ask`：每次关窗弹框问一次，可勾“记住我的选择”落到前两项之一。

关窗事件在 `main.rs` 的 `on_window_event` 里拦下，按上面的取值决定 `prevent_close` 还是放行。放行后仍由 `RunEvent::ExitRequested` 统一 `stop_all`，这条退出路径和之前一致。

“收进托盘”能保留实例，靠的是进程不退。拆掉 `KILL_ON_JOB_CLOSE` 让实例在进程消失后存活，会丢掉强制结束时的兜底清扫。还要把 pid 落盘，才能在下次启动接管。这条代价不成比例，没有采用。

托盘创建失败时降级为“停止并退出”：没有托盘就没有叫回窗口的入口，把窗口藏起来等于丢失。

关窗提示由后端发 `close-requested`，界面自行去重。用户按 Esc 关掉弹框不算回答，窗口本来就没关，再点一次关闭按钮会重新问。

### 7.6 界面

原设计稿（保留用于对照；实现时既没有走完整条链，也没有停在四屏，最终形态见“入门引导”一节）：装完还不能聊的根因是默认套装的 `model_packs` 为空、模型层系统提示词为空，所以向导原本要走完整条链：

1. 体检。
2. 确认安装目录，说明双模式与 UAC。
3. 安装或复用 Python 3.12。
4. 选套装。
5. 从双源装模块。
6. 解析依赖并建 venv。
7. 一键启动。
8. 做契约自检。
9. 引导配置模型。
10. 发一轮真实对话验证。

主界面分五块：按 role 分组的模块卡片、环境页、内嵌管理页容器、下载与日志、设置。卡片内列实例、active 徽标与切换入口。设置里有下载源、镜像、代理、已信任公钥与完整指纹、`keep_versions`、`both` 与 UAC 说明、遥测开关。另有两个导入入口：“导入本地 zip”与“导入本地文件夹（Git 仓库）”，确认框都显示“无新鲜度锚、不自动更新”。

七条真机 WebView 冒烟断言必须实测：

1. 收起后状态正确。
2. 悬浮球可恢复。
3. 缩放后输入框可见。
4. 子 WebView 随窗口缩放不脱版。
5. 未验证实例的确认框默认焦点在“取消”。
6. 第三方模块卡片与安装框可见“非沙箱”文案。
7. 切换 active 失败后旧实例仍在运行，徽标未变。

密钥边界见 [ADMIN_UI.md](ADMIN_UI.md)。内嵌管理页不等于代存密钥：子 WebView 是独立 origin，Cookie 与 localStorage 天然隔离，启动器不读写配置。

管理页看起来像启动器自带的页面，容易让人误解密钥归属。启动器主 UI 要渲染一条常驻横幅，写明边界。

<!-- stc-disable-next-line: 下一行含 M6 产品术语，STC G6 判为套话属误报 -->
实现状态（2026-11-14 更新）：界面分为骨架、共享层与九个视图。`index.html` 只放左侧栏、页头、正文容器、状态栏与模态挂点；`styles/app.css` 存两套语义令牌；`src/ui/main.ts` 做内存路由与全局刷新。九个视图在 `src/ui/views/`：概览、模块、下载、链路、环境、日志、管理、设置、导入本地。原“套装”页已删除：该页按 v1 的 `module_id` 列表规划安装，而 v2 的安装单位是 `module_id@variant`，页面上的“开始安装”从来没接通。在线安装在 M8 后独立成侧栏“下载”视图，见 7.7；链路是 M6 新增的导航第三项，见 7.5 的“链路编排”。共享层三件：`store.ts` 管数据与派生查询，`dom.ts` 管转义、toast 与模态，`theme.ts` 管深浅切换。

数据只认一处来源：实例与端口取 `list_instance_views`，环境取 `probe_environment`，信任表与保留数取 `settings_snapshot`。界面层不推算端口、不拼指纹，避免与后端分叉。

<!-- stc-disable-next-line: 下一行含 M6 产品术语，STC G6 判为套话属误报 -->
概览与模块两个视图分工固定：概览回答“现在什么状态”，模块负责具体动作。概览自上而下四段：状态卡、链路、资源占用表、环境与最近活动。状态卡给一句话结论、四个事实与一键启动；链路按 role 排节点，缺的层画虚线占位，点节点进模块页；资源表按实例列出状态与进程号。最近活动只有两个来源：实例的 `installed_at` 与本次环境自检时间。启动器没有持久事件流，不写“几点启动了谁”。

<!-- stc-disable-next-line: 下一行含 M6 产品术语，STC G6 判为套话属误报 -->
概览按一屏设计。页头 60 与状态栏 30 是固定值，正文可用高度由视口决定，密度档位因此用 `max-height` 媒体查询表达，与量 `#pbody` 高度等价。档位只减条数与内边距：先掉最近活动条数，再掉“环境与目录”的次要项，最后收成状态卡、链路与资源表三块，不减信息类型。资源表的 CPU 与内存两列是预留位，没有进程采样就写“—”，页脚写明未接入；不显示 0%，那会被当成实时值。

资源占用出现在三处，分工按“看整体 / 看单个 / 随时知道”排。概览资源表给每个实例一条 60 点趋势线与当前值，页脚给合计与采样时间。进程列是根 pid 与整棵树的进程数。模块卡片在实例名下面给一行 `mem · cpu · proc`，只给数字不画线：卡片是用来决定“要不要点进去”的。状态栏给合计，窗口宽度不足 1100 时整段省略，优先保住版本号。环境页不加这张表：该页负责 Python / Node / uv / GPU 那份环境事实，塞进去只会是同一份数据第二处呈现。

采样推送只改数字，不重绘。资源表重建行体、卡片改占用行的 `innerHTML`、状态栏重建外壳，三处都不动周围的 DOM。2 秒一次的整页重绘会让滚动位置与 hover 状态一直被打断。卡片左栏另补一条事实条（安装时长 · 判级 · 依赖状态）与两行描述。两项都填原先空着的那段，卡片高度不变。

环境检测是 `async` 命令，真正的探测跑在阻塞线程池里。Tauri 的同步命令执行在主线程，而一次体检要起六个子进程，同步跑就是窗口整段拖不动、画不出——这是“检测硬件时界面卡死”的成因。六项探测之间没有依赖，改成并行后总耗时等于最慢的一项，而不是累加。所有被拉起的子进程（PowerShell、Python、Node、nvidia-smi、curl、taskkill）都带 `CREATE_NO_WINDOW`，否则从 GUI 进程 spawn 控制台程序会让 Windows 逐个弹黑窗。

主题是深色、浅色、跟随系统三档，切换只改 `<html data-theme>`，不重建 DOM，所以滚动位置与展开状态不丢。两套配色共用同一组语义令牌：主色只表示“可点 / 当前”，绿色只表示“进程健康”。

“导入本地”有两条互不相同的路，页面上分成两块，不靠一个输入框猜意图：

- **本地包（.zip）**：三种给法都通——把文件拖到窗口任意位置、点“选择文件…”、或直接粘贴完整路径（按 Enter 也能检查）。拿到路径后由 `inspect_local_package` 读包内清单并判级，展示模块、版本、角色、签名状态与整包哈希，用户点安装后走 `install_local_package`。检查与安装分开，因为“导入”在别处通常意味着“直接生效”，而装进一个未验证的包会以用户权限运行。确认框对 B/C 类展示完整公钥指纹；D 类不给确认按钮。安装时带的是检查时看到的哈希，文件中途被换掉会直接失败。
- **本地目录（源码）**：扫描 → 登记，只写 `installed.json`，不复制也不删除文件。
- **旧版 v1 清单**：上游五仓的 `manifest.json` 没有 `schema_version`、`role`、`runtime`，签名段也只有 `algo` 与 `value`。扫描结果把这类目录标成“旧版清单”，点“补齐清单”打开向导；直接填路径点“登记目录”也会自动转到向导，不再甩一句 `missing field pubkey`。

补齐向导只让你拍板 v1 真正缺、又猜不出来的东西：`module_id` 的 namespace、`role`、`variant`、`ports` 与依赖准备方式。`entry.command` 和依赖文件名按目录内容预填，确认前可以改，右侧同时显示完整 JSON。其余字段由 v1 带过或固定：`category` 恒 `optional`、`signature` 恒 `null`、`files` 恒 `{}`、`publisher_fp` 不写、判定恒 C 类。这几项不给输入框，否则“补字段”会变成把本地目录伪装成官方签名包的通道。v1 把解释器写死在源码目录的 `.venv`，转换时换成 `{venv_python}`；写死的端口换成 `{port}`，`{repo}` 换成 `{module_dir}`。

生成物是 `data_root/instances/<key>/manifest-v2.json`，`installed.json` 记一个可选 `manifest_path` 指向生成物，源码目录一个字节都不改。运行时从 `AppStateV2::manifest_file()` 取清单，有 override 读生成物，否则读模块根的 `manifest.json`；启动、依赖准备、卡片展示与管理页地址六处共用这一个入口。catalog 安装与 zip 导入不经过转换，v1 包照旧硬拒。目录确认门禁仍观察源码目录，生成物不算进指纹。

这不只是把字段补齐：v2 由启动器在实例目录重建虚拟环境，首次启动要重新装依赖，向导里写明。预览与确认之间比对 v1 原文的 SHA-256，源码被改过就要求重新预览；生成物过不了两道解析不落盘，登记失败会把刚写的文件删掉。扫描、登记、预览、确认四个命令都跑在运行时线程池，几秒的目录遍历与哈希不会让窗口点不动。

拖拽走 Tauri 的 `tauri://drag-enter|drag-over|drag-leave|drag-drop` 四个事件：拖拽在操作系统层就被拦下，浏览器的 `dragover` / `drop` 不会触发，因此不能只靠 HTML5 拖放。监听在模块加载时注册一次（事件挂在窗口上，重复注册会叠加回调），拖入时高亮投放区，落到别的页面则先切到导入页再检查。只认第一个 `.zip`，拖进目录或别的文件会说明“模块包是 .zip，不是解压后的目录”。

文件选择器用 `tauri-plugin-dialog`，能力只开 `dialog:allow-open`：插件只负责返回路径，读文件仍由 Rust 命令自己做，没有放开 `fs` 插件。包从磁盘读，不走 base64 过桥——1.7 MB 的包翻成 base64 会多占内存且没有必要。

图标一律内联 SVG。先前用 `▦ ◫ ◈` 这类几何字符，缺字体的机器上会渲染成方块，换 SVG 后只依赖 `currentColor`。

界面文案按 STC 的 `for-web-dev` 规则写：称读者只用“你”，按钮以动词开头，报错写清发生了什么与下一步，空状态说明这里会出现什么、怎么开始。

### 入门引导

引导是聚光灯，不是流程。第一版做成了四屏向导（本机现状 → 选模块 → 装依赖 → 完成），实现完被否掉了：四屏向导把“配置”和“上手”拆成前后两段，用户必须按顺序走完才能用主界面，而装依赖那一步可能要几分钟。中途想回模块页看一眼刚装了什么，只能先关掉。

现在的形态是浮在真实界面上的聚光灯层，两条硬约束：

- **不挡点击**。`#tour` 整层 `pointer-events: none`，只有气泡可点。用户随时能自己装模块、改设置，回来接着看。挡住就退回成四屏向导了。
- **只指稳定锚点**。目标一律是侧栏项、页头按钮、状态栏这类不随数据重绘的节点。模块卡片在装依赖时会整块重画，聚光灯套上去洞就没了。需要动手的地方由气泡给跳转按钮，不代为执行。

七步：这是什么 → 模块页 → 目录按钮 → 环境页 → 一键启动 → 状态栏的密钥边界 → 日志页。每一步都对应界面上真实存在的地方，没有纯文案页。

实现要点：

- 挖洞是一个元素加 `box-shadow: 0 0 0 9999px` 画暗区，不是四片遮罩拼。目标移动时只改一个盒子的位置，暗区自动跟随，不用同步四个元素。
- 每 120ms 校一次位：目标可能因数据刷新移动，也可能被重绘掉。连续 4 次找不到就降级成居中气泡并提示“这一步要指的位置现在不在页面上”，给“切回去”按钮——静默卡在一个空位置上是最糟的降级。
- 层级 `z-index: 55`，在模态（60）之下：用户在引导里点开确认框时，模态要盖在引导之上正常可用，而不是被暗色遮罩压住。
- 只自动弹一次，条件是“桌面端 + 没看过 + 一个实例都没装”。第三条是给老用户的：升级后已经装过模块的人不需要再被教一遍“模块是什么”，想看去设置页。
- 状态仍存 `state/onboarding.json`，字段不变。走完记 `skipped: false`，中途关掉记 `skipped: true`，两种都不再自动弹。设置页页头常驻“走一遍引导”（五个分组下都可见，不藏在“诊断”里），且重看不改状态。
- 气泡定位、挖洞、居中与视口判定都是纯函数（`placePop` / `holeOf` / `centerPop` / `viewport`），16 项单测钉住四种贴边、首选侧装不下时的退让、视口夹取与冷启动的错误尺寸。
- **不拿 layout viewport 定位**。WebView 冷启动时 `innerHeight` 可能远大于真实窗口（实测上万像素），第一版用 CSS `top: 50%` 居中，气泡因此落在窗口下方，要用户拖一下窗口才出现。`viewport()` 取 `innerHeight` / `visualViewport` / `outerHeight` / `screen.availHeight` 四者最小值——真实可见区域不会比其中任何一个更大。居中坐标也由 JS 算成像素写进 style，跟着每 120ms 的校位一起重算，窗口尺寸一同步，下一拍就纠正。
- 首版的“首次下载量估算”与“选模块批量装”随之删掉：下载视图已经显示每个包的体积，再在引导里估一遍只会和真实占用对账不上。`onboarding_facts` 改名 `storage_facts`，内容（数据根、实例数、解释器与缓存字节、数据根总占用）搬进设置页“存储与清理”——那里才是这些数据该出现的地方。

### 7.7 子 WebView

渲染路径：主窗口保留自己的 WebView，管理页作为 `Window::add_child` 挂上来的**原生子视图**，覆盖内容区 `#admin-slot` 的坐标。原设计写的是“主窗口用 `Window::builder` 建无 WebView 的壳、主 UI 也作为子 WebView”，实现时没有走这条：那要改 `tauri.conf.json` 的窗口定义、主 UI 的挂载方式与整个 capability 适配，而验收只要求管理页在启动器窗口内。保留主 WebView 不动，五个既有视图零回归。管理页仍是顶层 WebView，不是 iframe，三个上游的 `X-Frame-Options: DENY` 不受影响。

四条行为约束：

1. URL 只能来自 `admin_url_v2`（读 manifest 的 `admin_ui.web_ui.path` 与端口表），前端不传地址；`admin_host::validate_mount_request` 再验一次回环、端口与路径。子 WebView 还挂了 `on_navigation`，只允许同 host 同端口的站内跳转——否则管理页能跳到本机另一个模块的服务当跳板。端口取该实例的实际分配端口，备用端口同样成立。校验允许 `path = "/"`：官方样例 `dounai-input` 与 `moodvoice` 的管理页就在服务根。M4 真机首测发现旧校验把根路径判成“缺少路径”、使这两个模块全部降级成独立窗口，现只挡路径里的 `..`，并加了遍历三个官方样例 manifest 的回归测试。
2. 创建在独立线程里跑（`TauriAdminHost::mount` 起线程 + channel + 15s 超时）。Windows 上 Webview2 的 COM 初始化会死锁在 `about:blank`，命令线程里建窗是已知的死锁源；连续切换多个实例也不该在命令线程里排队。
3. **capability 按 webview label 授权**。`default.json` 用 `"webviews": ["main"]` 而不是 `"windows": ["main"]`：Tauri 的 ACL 判定是“webviews 匹配 **或** windows 匹配”，而内嵌页挂在 `main` 窗口下，用 `windows` 会让内嵌页继承主窗口的全部命令权限。改成按 label 后，内嵌页（`admin-embed-*`）与独立窗口（`admin-*`）都不匹配，没有任何权限。两条路径仍共用一份 `initialization_script_for_all_frames` 清掉 `__TAURI__` / `__TAURI_INTERNALS__` 等注入——capability 是硬隔离，清注入是纵深防御，不能只做一半。`for_all_frames` 是必须的，上游页面可能用 iframe 加载子页面。
4. 生命周期绑定进程状态。实例未启动显示本地占位页，不显示连接错误；health 从非健康变健康时 reload 一次；进程退出时隐藏子视图并回到占位；卸载时 `admin_host_unmount` 销毁。切到别的视图用 `hide` 而不是 `close`——原生视图不会跟着 DOM 消失，不藏就会浮在下一页上，而隐藏能保住页面里填了一半的表单。label 按 `instance_id` 派生（非法字符替换后加哈希），重复点击复用同一个子视图。

`admin_host.rs` 是 M0 冻结契约，M4 起由 `TauriAdminHost` 真正实现 `AdminHost` 的 mount / unmount / reload 三方法。勘误（2026-11-13 真机）：`validate_mount_request` 原本还要求“路径非空”，与官方样例 `web_ui.path = "/"` 冲突；这条规则在 M4 之前没有消费者，第一次接入消费者即暴露。现只保留回环、端口与 `..` 三项检查——host 与 port 仍锁死，放行服务根不放宽安全边界。resize 与 visible 没有生命周期语义，作为宿主自己的方法，不进 trait。`web_ui.embed = false` 的模块按声明开独立窗口，不算降级失败；子 WebView 创建失败时同样自动退化为独立窗口，URL 不变、模块服务仍在跑，不丢状态。

坐标由 UI 一处算、core 一处下发：`clampAdminBounds` 把容器矩形夹进可见视口（负坐标与零尺寸会被 `validate_mount_request` 硬拒），窗口缩放时 120ms 一拍重下发，所以这一页不滚动。6 项前端单测钉住夹取、完全不可见与极小窗口。

注入范围仍待真机复核：主窗口 `bridge.ts` 依赖 `window.__TAURI__`，不能全局关 `withGlobalTauri`；清理脚本只作用于管理页与独立窗口的所有 frame。7.6 的七条真机冒烟断言里，第 4 条要用内嵌页实测。

## 8. 与 SECURITY.md 的分工

[SECURITY.md](SECURITY.md) 写面向用户的披露：四级验签结果、已知限制、密钥归属与漏洞报告流程。本文件写给开发者的行为约束。

安装确认框、模块卡片与 README 三处都要写明同一件事。

文案是“本版不提供能力沙箱，模块拥有当前用户权限”。不得用“安全”“已隔离”这类模糊措辞代替。
