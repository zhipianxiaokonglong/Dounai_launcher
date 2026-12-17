//! M3 启动编排：把 v2 实例、manifest 与环境引擎拼成 `StartRequest`。
//!
//! 本模块不碰 Tauri，也不启动进程；`Supervisor::start` 的调用留在命令面。
//! 这样端口选择、占位符展开、目录确认门禁与契约探测地址都能离线断言。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use launcher_core::lifecycle::RolesDoc;
use launcher_core::m2::installed::Instance;
use launcher_core::m2::local::{observe_source, require_confirmed};
use launcher_core::m2::{reserved_env_key, valid_env_key, InstanceSourceKind, M2Error};
use launcher_core::manifest::{expand_placeholders, ModuleManifestV2, Role};
use launcher_core::paths::Paths;
use launcher_core::time::utc_now;

use crate::docker::{container_name, generate_token, image_tag, DockerEngine};
use crate::lifecycle_runtime::{ContainerLaunch, StartRequest};
use crate::process::win::SpawnSpec;
use crate::state_v2::AppStateV2;

/// 包内 manifest 文件名，与 zip 契约一致。
pub const MANIFEST_FILE: &str = "manifest.json";

/// 启动器写给总装层（Dounai）的端点清单文件名，落在 `state/` 下。
pub const ENDPOINTS_FILE: &str = "endpoints.json";
/// 启动器把清单路径注入 shell 实例的环境变量名。总装层只读这份文件。
pub const ENDPOINTS_ENV: &str = "DOUNAI_ENDPOINTS_FILE";
/// 端点清单 schema 版本，与 Dounai `get_runtime_endpoints` 的校验保持一致。
pub const ENDPOINTS_SCHEMA_VERSION: u8 = 1;

/// `state/endpoints.json` 的形状。
///
/// Dounai 侧反序列化要求三个字段齐全；`endpoints` 的键只允许
/// `input` / `llm` / `output` / `dexkit`，值是 `http://` + 回环地址。
/// 任何一项越界都会让 Dounai 整份清单拒收，所以这里只写自有算出来的值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointsManifest {
    pub schema_version: u8,
    pub generated_at: String,
    pub endpoints: BTreeMap<String, String>,
}

/// 展开后的启动输入。命令面把它交给 `Supervisor::start`。
#[derive(Debug, Clone)]
pub struct LaunchPlan {
    pub request: StartRequest,
    pub manifest: ModuleManifestV2,
}

/// 构造启动请求。
///
/// 顺序刻意为「目录确认 → 环境校验 → 占位符展开 → 命令安全拆分」：
/// 任何一步失败都不会产生进程，也不会写状态文件。
pub fn build_start_request(
    state: &AppStateV2,
    instance: &Instance,
    port: Option<u16>,
    roles: &RolesDoc,
) -> Result<LaunchPlan, String> {
    let module_dir = state.module_dir(instance);
    let manifest_path = state.manifest_file(instance);
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("读取实例 manifest 失败（{}）：{e}", manifest_path.display()))?;
    let package_manifest = launcher_core::m2::manifest::PackageManifest::parse(&text)
        .map_err(|e| format!("实例 manifest 不是合法的 module-v2：{e}"))?;
    let runtime_manifest: ModuleManifestV2 =
        serde_json::from_value(package_manifest.raw.clone())
            .map_err(|e| format!("实例 manifest 缺少运行时字段：{e}"))?;
    if runtime_manifest.role != instance.role {
        return Err(format!(
            "实例 {} 的角色与 manifest 不一致（{:?} vs {:?}）",
            instance.instance_id, instance.role, runtime_manifest.role
        ));
    }

    // dir 实例：源码变更确认前禁止启动，观察结果只用于比对，不写回状态。
    if instance.source_kind == InstanceSourceKind::Dir {
        let observed = observe_source(&module_dir, &utc_now()).map_err(confirm_error)?;
        require_confirmed(instance.head_confirmed.as_deref(), &observed).map_err(confirm_error)?;
    }

    let port = port
        .or_else(|| runtime_manifest.default_port())
        .unwrap_or(8101);
    let port_text = port.to_string();
    let module_text = module_dir.to_string_lossy().into_owned();
    let data_dir = state.paths.instance_data_dir_keyed(&instance.instance_id);
    let data_text = data_dir.to_string_lossy().into_owned();
    let install_text = state.paths.install_root.to_string_lossy().into_owned();
    let app_local = state.paths.data_root.to_string_lossy().into_owned();

    // 容器实例不建 venv：镜像在 prepare 阶段构建好，启动只做 docker run。
    // native 数据面必须已有生成好的 venv（启动不重跑 prepare）。
    let is_docker = instance.engine == launcher_core::m2::Engine::Docker;
    let prepared = if instance.role.needs_runtime() && !is_docker {
        Some(
            launcher_core::verify_instance(&state.paths, &instance.instance_id).map_err(|e| {
                format!("这个实例的依赖还没装好（{e}）。先在卡片上点「安装依赖」，装完再启动。")
            })?,
        )
    } else {
        None
    };

    let venv_python = prepared
        .as_ref()
        .map(|p| p.venv_python.to_string_lossy().into_owned())
        .unwrap_or_default();
    let instance_venv = prepared
        .as_ref()
        .and_then(|p| {
            p.venv_python
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
        })
        .unwrap_or_default();

    let pairs: Vec<(&str, &str)> = vec![
        ("venv_python", venv_python.as_str()),
        ("instance_venv", instance_venv.as_str()),
        ("module_dir", module_text.as_str()),
        ("data_dir", data_text.as_str()),
        ("install_root", install_text.as_str()),
        ("app_local", app_local.as_str()),
        ("port", port_text.as_str()),
        ("repo", module_text.as_str()),
    ];

    let command = expand_placeholders(&runtime_manifest.entry.command, &pairs);
    if command.contains("{venv_python}") && instance.role.needs_runtime() {
        return Err("启动命令仍含未展开的 {venv_python}".into());
    }
    let (program, args) = split_command(&command)?;

    let mut env: BTreeMap<String, String> = prepared
        .as_ref()
        .map(|p| p.env_vars.clone())
        .unwrap_or_default();
    for (key, raw) in &runtime_manifest.entry.env {
        if !valid_env_key(key) || reserved_env_key(key) {
            return Err(format!("manifest 的非法环境变量键名：{key}"));
        }
        env.insert(key.clone(), expand_placeholders(raw, &pairs));
    }
    env.insert("DOUNAI_PORT".into(), port_text.clone());
    prepend_python_path(&mut env, &module_dir);
    inject_endpoints_env(&mut env, instance.role, &state.paths);

    // 容器实例：命令不交给 native 执行，改用 Dockerfile 的 CMD。
    // 宿主端口注入要撤销，否则容器内会改监听分配端口导致映射失效。
    let container = if is_docker {
        Some(build_container_launch(
            state,
            instance,
            &package_manifest,
            port,
            &data_dir,
            &module_dir,
        )?)
    } else {
        None
    };

    let working_dir = prepared
        .as_ref()
        .map(|p| p.working_dir.clone())
        .unwrap_or_else(|| module_dir.clone());
    let working_raw = runtime_manifest
        .entry
        .working_dir
        .as_deref()
        .map(|w| expand_placeholders(w, &pairs));
    let working_dir = match working_raw {
        Some(raw) if !raw.trim().is_empty() => {
            let path = PathBuf::from(&raw);
            if path.is_absolute() {
                path
            } else {
                launcher_core::security::safe_join(&working_dir, &raw)
                    .map_err(|e| format!("working_dir 越界：{e}"))?
            }
        }
        _ => working_dir,
    };

    let health_url = roles
        .health(instance.role)
        .map(|h| format!("http://127.0.0.1:{port}{}", h.path));
    let contract_url = roles
        .contract_probe(instance.role)
        .map(|p| format!("http://127.0.0.1:{port}{}", p.path));
    let timeout_ms = roles
        .health(instance.role)
        .map(|h| h.timeout_ms)
        .or_else(|| roles.contract_probe(instance.role).map(|p| p.timeout_ms))
        .unwrap_or(3000);
    // 单次请求超时管不了冷启动：Python 要先把解释器和 import 全加载完才监听端口。
    let startup_budget_ms = roles
        .health(instance.role)
        .map(|h| h.startup_timeout_ms)
        .unwrap_or_else(launcher_core::lifecycle::default_startup_timeout_ms);

    Ok(LaunchPlan {
        request: StartRequest {
            instance_id: instance.instance_id.clone(),
            role: instance.role,
            spec: SpawnSpec {
                program: PathBuf::from(program),
                args,
                working_dir,
                env,
                // 子进程输出可能含用户内容，默认丢弃；设置页或日志页打开才接管管道。
                capture_output: state.child_output(),
            },
            container,
            health_url,
            contract_url,
            timeout_ms,
            startup_budget_ms,
            log_dir: Some(state.paths.instance_logs_dir_keyed(&instance.instance_id)),
        },
        manifest: runtime_manifest,
    })
}

/// 构造容器启动参数。所有字符串由启动器拼接，manifest 只提供已验签的声明值。
///
/// fail-closed 顺序：manifest 有 container 声明 → Docker 可用 → 镜像已构建。
/// 任何一步不满足都报错，绝不静默退回 native——否则用户以为在用容器。
fn build_container_launch(
    state: &AppStateV2,
    instance: &launcher_core::m2::installed::Instance,
    manifest: &launcher_core::m2::manifest::PackageManifest,
    host_port: u16,
    data_dir: &std::path::Path,
    module_dir: &std::path::Path,
) -> Result<ContainerLaunch, String> {
    use launcher_core::m2::manifest::ContainerSpec;

    let spec: &ContainerSpec = manifest.container.as_ref().ok_or_else(|| {
        format!(
            "实例 {} 标了 docker 引擎，但 manifest 没有 container 声明",
            instance.instance_id
        )
    })?;

    let engine = DockerEngine::detect().map_err(|e| e.to_string())?;
    engine
        .ensure_ready()
        .map_err(|e| format!("引擎未就绪，无法启动容器实例：{e}"))?;

    let tag = image_tag(&instance.instance_id);
    if !engine.image_exists(&tag) {
        return Err(format!(
            "容器镜像还没构建。先在卡片上点「构建镜像」，装完再启动（镜像：{tag}）。"
        ));
    }

    // 数据目录挂到第一个 volume_path；其余路径按 data 子目录顺序绑定。
    let mut volumes: Vec<String> = Vec::new();
    if let Some(first) = spec.volume_paths.first() {
        volumes.push(format!("{}:{}", data_dir.to_string_lossy(), first));
    }
    // manifest 声明的容器专属变量。端口与 HOST 类键在 core 校验时已拒。
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let data_text = data_dir.to_string_lossy().into_owned();
    let module_text = module_dir.to_string_lossy().into_owned();
    for (key, raw) in &spec.env {
        let expanded = expand_placeholders(
            raw,
            &[("data_dir", &data_text), ("module_dir", &module_text)],
        );
        env.insert(key.clone(), expanded);
    }

    // 契约探测 token：manifest 只给键名，值由启动器生成，容器与探测共用。
    let probe_token = spec.probe_token_env.as_ref().map(|key| {
        let token = generate_token(&instance.instance_id);
        env.insert(key.clone(), token.clone());
        token
    });

    Ok(ContainerLaunch {
        engine,
        container: container_name(&instance.instance_id),
        image: tag,
        host_port,
        internal_port: spec.internal_port,
        volumes,
        env,
        probe_token,
        log_dir: Some(state.paths.instance_logs_dir_keyed(&instance.instance_id)),
    })
}

/// `src` 布局的包要自己补 import 路径。
///
/// 引擎的 `uv sync` 带 `--no-install-project`：包自身不会装进 venv，
/// 而 `python -m <pkg>` 只看得到工作目录。包根下是 `src/<pkg>` 时，
/// 子进程会直接 `No module named <pkg>` 退出（退出码 1，几秒内消失）。
/// 只补 `src`，不动包根：flat 布局本来就能从 cwd 找到包，把包根塞进
/// `PYTHONPATH` 反而可能遮蔽标准库同名模块。
fn prepend_python_path(env: &mut BTreeMap<String, String>, module_dir: &std::path::Path) {
    let src = module_dir.join("src");
    if !src.is_dir() {
        return;
    }
    let src = src.to_string_lossy().into_owned();
    // manifest 已经设了 PYTHONPATH 的话保留它，把自己的放前面。
    let merged = match env.get("PYTHONPATH").map(|value| value.trim()) {
        Some(existing) if !existing.is_empty() => format!("{src};{existing}"),
        _ => src,
    };
    env.insert("PYTHONPATH".into(), merged);
}

fn confirm_error(error: M2Error) -> String {
    format!("目录实例启动被拒：{error}")
}

/// 只按空白切分，拒绝 shell 元字符；命令一律来自已验签 manifest。
pub fn split_command(command: &str) -> Result<(String, Vec<String>), String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("manifest 没有启动命令".into());
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '|' | '&' | ';' | '>' | '<' | '`' | '$'))
    {
        return Err(format!("启动命令含 shell 元字符，拒绝执行：{trimmed}"));
    }
    let mut parts = trimmed.split_whitespace();
    let program = parts
        .next()
        .ok_or_else(|| "manifest 没有启动程序".to_string())?
        .to_string();
    Ok((program, parts.map(str::to_string).collect()))
}

/// 已登记的全部实例（含停用的）。
///
/// 端口分配与实例视图都按这个全集算：备用端口是顺序分配的，只拿当前
/// 一个实例去算，每个非 active 实例都会分到同一个端点号。
pub fn all_instances(state: &AppStateV2) -> Vec<Instance> {
    state.with_installed(|s| s.instances.values().cloned().collect())
}

/// active 实例用规范端口；其余按字典序分配备用端口段。
pub fn assign_ports(
    state: &AppStateV2,
    roles: &RolesDoc,
    instances: &[Instance],
) -> BTreeMap<String, Option<u16>> {
    let mut used: Vec<u16> = Vec::new();
    let active = state.with_installed(|s| s.active.clone());
    let mut out = BTreeMap::new();
    // 先固定 active 实例的规范端口，避免被备用端口抢占。
    for instance in instances {
        let port = if active.values().any(|id| id == &instance.instance_id) {
            roles.canonical_port(instance.role)
        } else {
            None
        };
        if let Some(p) = port {
            used.push(p);
        }
        out.insert(instance.instance_id.clone(), port);
    }
    let mut next_index = 0u16;
    for instance in instances {
        if out.get(&instance.instance_id).and_then(|p| *p).is_some()
            || !instance.role.needs_runtime()
        {
            continue;
        }
        let mut candidate = state.with_installed(|s| s.standby_port(next_index));
        while used.contains(&candidate) {
            next_index += 1;
            candidate = state.with_installed(|s| s.standby_port(next_index));
        }
        used.push(candidate);
        out.insert(instance.instance_id.clone(), Some(candidate));
        next_index += 1;
    }
    out
}

/// 端点清单的落盘路径：`<data_root>/state/endpoints.json`。
pub fn endpoints_manifest_path(paths: &Paths) -> PathBuf {
    paths.state_dir().join(ENDPOINTS_FILE)
}

/// DexKit 以 `auxiliary` 角色登记，模块名带 `dexkit`（如 `local/dexkit`、
/// `dounai/dexkit`）。不能用 `auxiliary_kind` 判断：那是通用展示标签，
/// 别的旁路模块也可能填同一个值。
fn is_dexkit_module(module_id: &str) -> bool {
    let tail = module_id.rsplit(['/', '\\']).next().unwrap_or(module_id);
    tail.to_ascii_lowercase().contains("dexkit")
}

/// 当前实例表对应的端点集合。
///
/// - `input` / `llm` / `output`：取各自 active 实例的实际端口（规范端口
///   8101-8103）。active 槽为空时不写这一项，让总装层保留默认值或手动配置。
/// - `dexkit`：取已登记的 DexKit auxiliary 实例按 `assign_ports` 分到的端口
///   （非 active 实例一律落在 18101+ 的备用端口段）；没有登记 DexKit 时不写。
///
/// 只按实例表计算，不看进程是否在跑：服务没起来时总装层应显示「未连接」，
/// 但指向的端口仍是它启动后会用的那个。
pub fn build_endpoints(state: &AppStateV2, roles: &RolesDoc) -> BTreeMap<String, String> {
    let instances = all_instances(state);
    let ports = assign_ports(state, roles, &instances);
    let active = state.with_installed(|s| s.active.clone());
    let mut endpoints = BTreeMap::new();
    for key in ["input", "llm", "output"] {
        let Some(id) = active.get(key) else { continue };
        let Some(port) = ports.get(id).copied().flatten() else {
            continue;
        };
        endpoints.insert(key.to_string(), format!("http://127.0.0.1:{port}"));
    }
    // `all_instances` 按 instance_id 有序，登记了多个 DexKit 时取字典序第一个，
    // 结果稳定且与 `assign_ports` 的分配顺序一致。
    if let Some(port) = instances
        .iter()
        .filter(|i| i.role == Role::Auxiliary && is_dexkit_module(&i.module_id))
        .find_map(|i| ports.get(&i.instance_id).copied().flatten())
    {
        endpoints.insert("dexkit".to_string(), format!("http://127.0.0.1:{port}"));
    }
    endpoints
}

/// 写 `state/endpoints.json`，返回清单路径。
///
/// 已有文件的端点集合与本次一致时不重写：保留原 `generated_at`，也避免每次
/// 启动或每次点启动都无意义地替换文件（总装层可能正读到一半）。
pub fn write_endpoints_manifest(state: &AppStateV2, roles: &RolesDoc) -> Result<PathBuf, String> {
    let path = endpoints_manifest_path(&state.paths);
    let endpoints = build_endpoints(state, roles);
    if let Ok(existing) = launcher_core::state::read_json::<EndpointsManifest>(&path) {
        if existing.schema_version == ENDPOINTS_SCHEMA_VERSION && existing.endpoints == endpoints {
            return Ok(path);
        }
    }
    let doc = EndpointsManifest {
        schema_version: ENDPOINTS_SCHEMA_VERSION,
        generated_at: utc_now(),
        endpoints,
    };
    launcher_core::state::write_json(&path, &doc).map_err(|e| format!("写端点清单失败：{e}"))?;
    Ok(path)
}

/// 刷新端点清单；失败只记启动器日志，不阻断安装、切换与启动流程。
///
/// 调用点：启动器启动时、安装/卸载/切换 active 改变端口分配之后、以及任何
/// 实例启动之前（保证 shell 拿到的清单是最新的）。
pub fn refresh_endpoints_manifest(state: &AppStateV2) -> Option<PathBuf> {
    let roles = match launcher_core::lifecycle::embedded_roles() {
        Ok(roles) => roles,
        Err(error) => {
            state.app_log_line("endpoints", &format!("内嵌 roles 契约不可用：{error}"));
            return None;
        }
    };
    match write_endpoints_manifest(state, &roles) {
        Ok(path) => Some(path),
        Err(error) => {
            state.app_log_line("endpoints", &error);
            None
        }
    }
}

/// shell（总装层）子进程从环境变量拿清单路径；其余角色不需要。
fn inject_endpoints_env(env: &mut BTreeMap<String, String>, role: Role, paths: &Paths) {
    if role == Role::Shell {
        env.insert(
            ENDPOINTS_ENV.into(),
            endpoints_manifest_path(paths)
                .to_string_lossy()
                .into_owned(),
        );
    }
}

/// 启动集合按 role 拓扑序，拓扑内按 instance_id 稳定排序。
pub fn ordered_instances(
    roles: &RolesDoc,
    instances: Vec<Instance>,
) -> Result<Vec<Instance>, String> {
    let mut wanted: Vec<Role> = instances.iter().map(|i| i.role).collect();
    wanted.sort_by_key(|r| format!("{:?}", r));
    wanted.dedup_by_key(|r| *r);
    let order = launcher_core::lifecycle::startup_order(roles, &wanted)
        .map_err(|e| format!("roles 拓扑排序失败：{e}"))?;
    let mut out = Vec::new();
    for role in order {
        let mut group: Vec<Instance> = instances
            .iter()
            .filter(|i| i.role == role)
            .cloned()
            .collect();
        group.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
        out.extend(group);
    }
    Ok(out)
}

/// 安装后把包内 manifest 原文写回包目录：`install_package` 只写 files，
/// 启动与 `read_module_manifests` 都需要这份原文（验签对象不能由命令面重造）。
pub fn write_manifest(module_dir: &std::path::Path, raw: &serde_json::Value) -> Result<(), String> {
    let text =
        serde_json::to_string_pretty(raw).map_err(|e| format!("序列化 manifest 失败：{e}"))?;
    if text.is_empty() {
        return Err("manifest 原文为空".into());
    }
    // 一次原子写，避免半截 JSON 被后续启动读到。
    launcher_core::state::write_bytes_once(&module_dir.join(MANIFEST_FILE), text.as_bytes())
        .map_err(|e| format!("写回 manifest 失败：{e}"))
}

/// 包目录统一放在 `instances/<key>/package`，与 venvs/data/logs 隔开。
pub fn package_dir(paths: &Paths, instance_id: &str) -> PathBuf {
    paths.instance_dir_keyed(instance_id).join("package")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use launcher_core::paths::InstallMode;

    fn state() -> (tempfile::TempDir, AppStateV2) {
        let dir = tempfile::tempdir().unwrap();
        let state = AppStateV2::new(dir.path().join("app"), dir.path().join("data")).unwrap();
        (dir, state)
    }

    #[test]
    fn split_command_rejects_shell_metacharacters() {
        assert_eq!(
            split_command("python -m demo").unwrap(),
            ("python".into(), vec!["-m".into(), "demo".into()])
        );
        assert!(split_command("python -m demo | cmd").is_err());
        assert!(split_command("   ").is_err());
    }

    /// 三个非 active 实例各占一个备用端口。
    ///
    /// 回归点：端口必须按整张实例表分配。只传当前实例时每个都会拿到
    /// `18101`，后启动的两个撞端口退出（真机日志里 exit code=3）。
    #[test]
    fn standby_ports_are_unique_across_instances() {
        let (_dir, state) = state();
        let roles = launcher_core::lifecycle::embedded_roles().unwrap();
        let instances: Vec<Instance> = [
            ("dounai/dounai-input@stable", Role::Input),
            ("dounai/omninexus@stable", Role::Llm),
            ("dounai/moodvoice@stable", Role::Output),
        ]
        .into_iter()
        .map(|(id, role)| demo_instance(id, role))
        .collect();
        state
            .mutate_installed(|s| {
                for instance in &instances {
                    s.instances
                        .insert(instance.instance_id.clone(), instance.clone());
                }
                Ok(())
            })
            .unwrap();

        let all = all_instances(&state);
        assert_eq!(all.len(), 3, "端口分配必须覆盖全部已登记实例");

        let ports = assign_ports(&state, &roles, &all);
        let picked: Vec<u16> = instances
            .iter()
            .map(|instance| {
                ports
                    .get(&instance.instance_id)
                    .copied()
                    .flatten()
                    .expect("每个需要运行时的实例都要分到端口")
            })
            .collect();
        let unique: BTreeSet<u16> = picked.iter().copied().collect();
        assert_eq!(unique.len(), 3, "多个实例拿到了同一个端口：{picked:?}");
    }

    /// src 布局的包：`src` 要进 PYTHONPATH，否则 `python -m <pkg>` 找不到包。
    #[test]
    fn src_layout_is_added_to_pythonpath() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/demo")).unwrap();

        let mut env = BTreeMap::new();
        prepend_python_path(&mut env, dir.path());
        let value = env.get("PYTHONPATH").expect("src 布局必须补 PYTHONPATH");
        assert!(value.starts_with(&dir.path().join("src").to_string_lossy().into_owned()));

        // manifest 自己设了就拼在前面，不覆盖。
        let mut env = BTreeMap::new();
        env.insert("PYTHONPATH".into(), "D:/keep".into());
        prepend_python_path(&mut env, dir.path());
        let value = env.get("PYTHONPATH").unwrap();
        assert!(value.ends_with(";D:/keep"), "原有值要保留：{value}");

        // flat 布局不动：包根进 PYTHONPATH 可能遮蔽标准库同名模块。
        let flat = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(flat.path().join("demo")).unwrap();
        let mut env = BTreeMap::new();
        prepend_python_path(&mut env, flat.path());
        assert!(!env.contains_key("PYTHONPATH"));
    }

    fn demo_instance(id: &str, role: Role) -> Instance {
        named_instance(id, "dounai/demo", role)
    }

    fn named_instance(id: &str, module_id: &str, role: Role) -> Instance {
        Instance {
            instance_id: id.into(),
            module_id: module_id.into(),
            variant: "stable".into(),
            version: "1.0.0".into(),
            package_seq: 1,
            role,
            category: launcher_core::m2::Category::Optional,
            publisher_fp: None,
            verdict: launcher_core::m2::Verdict::A,
            confirmed_at: "2026-01-01T00:00:00Z".into(),
            installed_at: "2026-01-01T00:00:00Z".into(),
            source_kind: launcher_core::m2::InstanceSourceKind::Zip,
            engine: launcher_core::m2::Engine::Native,
            source_path: None,
            source_id: None,
            git: None,
            pinned: false,
            auto_update: true,
            zip_sha256: None,
            expected_signer_fp: None,
            signature_present: None,
            allow_unsigned_once: None,
            head_confirmed: None,
            data_dir: None,
            manifest_path: None,
            note: None,
        }
    }

    #[test]
    fn package_dir_is_namespaced_by_instance_key() {
        let (_dir, state) = state();
        let dir = package_dir(&state.paths, "dounai/demo@stable");
        assert!(dir.to_string_lossy().contains("instances"));
        assert!(dir.ends_with("package"));
        assert!(!dir.to_string_lossy().contains("dounai/demo@stable"));
    }

    #[test]
    fn manifest_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let raw = serde_json::json!({"schema_version": 2, "module_id": "dounai/demo"});
        write_manifest(dir.path(), &raw).unwrap();
        let text = std::fs::read_to_string(dir.path().join(MANIFEST_FILE)).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            raw
        );
    }

    fn install_all(state: &AppStateV2, instances: &[&Instance], active: &[(&str, &Instance)]) {
        state
            .mutate_installed(|s| {
                for instance in instances {
                    s.instances
                        .insert(instance.instance_id.clone(), (*instance).clone());
                }
                for (role, instance) in active {
                    s.active
                        .insert((*role).into(), instance.instance_id.clone());
                }
                Ok(())
            })
            .unwrap();
    }

    /// 端点清单是给 Dounai 的跨仓契约：schema_version=1、generated_at 非空、
    /// 键只用 input/llm/output/dexkit；active 取规范端口，DexKit 取 auxiliary
    /// 实例按整张实例表分配到的备用端口——不是随便哪个 auxiliary。
    #[test]
    fn endpoints_manifest_lists_active_roles_and_dexkit_standby_port() {
        let (_dir, state) = state();
        let roles = launcher_core::lifecycle::embedded_roles().unwrap();
        let input = demo_instance("local/dounai-input@local", Role::Input);
        let llm = demo_instance("local/omninexus@local", Role::Llm);
        let output = demo_instance("local/moodvoice@local", Role::Output);
        let shell = named_instance("local/dounai-ui@local", "local/dounai-ui", Role::Shell);
        // 备用端口按 instance_id 字典序分配：`local/aux-notes@local` 在 DexKit
        // 之前拿 18101，DexKit 拿 18102。端点必须取 DexKit 自己的端口。
        let notes = named_instance("local/aux-notes@local", "local/aux-notes", Role::Auxiliary);
        let dexkit = named_instance("local/dexkit@local", "local/dexkit", Role::Auxiliary);
        install_all(
            &state,
            &[&input, &llm, &output, &shell, &notes, &dexkit],
            &[("input", &input), ("llm", &llm), ("output", &output)],
        );

        let path = write_endpoints_manifest(&state, &roles).unwrap();
        assert_eq!(path, state.paths.state_dir().join("endpoints.json"));
        let doc: EndpointsManifest = launcher_core::state::read_json(&path).unwrap();
        assert_eq!(doc.schema_version, 1);
        assert!(!doc.generated_at.is_empty());
        assert_eq!(
            doc.endpoints.get("input").map(String::as_str),
            Some("http://127.0.0.1:8101")
        );
        assert_eq!(
            doc.endpoints.get("llm").map(String::as_str),
            Some("http://127.0.0.1:8102")
        );
        assert_eq!(
            doc.endpoints.get("output").map(String::as_str),
            Some("http://127.0.0.1:8103")
        );
        assert_eq!(
            doc.endpoints.get("dexkit").map(String::as_str),
            Some("http://127.0.0.1:18102")
        );
        assert!(
            doc.endpoints
                .keys()
                .all(|k| ["input", "llm", "output", "dexkit"].contains(&k.as_str())),
            "Dounai 只接受这四个键：{:?}",
            doc.endpoints.keys().collect::<Vec<_>>()
        );
    }

    /// 槽位空的角色不写；DexKit 端口随整张实例表的备用端口分配变化；
    /// 文件里的端点没变时不重写（保留 generated_at）。
    #[test]
    fn endpoints_manifest_follows_port_assignment_and_skips_unchanged_writes() {
        let (_dir, state) = state();
        let roles = launcher_core::lifecycle::embedded_roles().unwrap();
        let llm_a = named_instance("dounai/omninexus@stable", "dounai/omninexus", Role::Llm);
        let llm_b = named_instance("dounai/omninexus@dev", "dounai/omninexus", Role::Llm);
        let dexkit = named_instance("local/dexkit@local", "local/dexkit", Role::Auxiliary);
        install_all(&state, &[&llm_a, &llm_b, &dexkit], &[("llm", &llm_a)]);

        // active 的 llm 占 8102；非 active 的 @dev 先拿 18101，DexKit 拿 18102。
        let endpoints = build_endpoints(&state, &roles);
        assert_eq!(
            endpoints.get("llm").map(String::as_str),
            Some("http://127.0.0.1:8102")
        );
        assert_eq!(
            endpoints.get("dexkit").map(String::as_str),
            Some("http://127.0.0.1:18102")
        );
        assert!(!endpoints.contains_key("input"));
        assert!(!endpoints.contains_key("output"));

        let path = write_endpoints_manifest(&state, &roles).unwrap();
        let mut doc: EndpointsManifest = launcher_core::state::read_json(&path).unwrap();
        doc.generated_at = "sentinel".into();
        launcher_core::state::write_json(&path, &doc).unwrap();
        write_endpoints_manifest(&state, &roles).unwrap();
        let doc: EndpointsManifest = launcher_core::state::read_json(&path).unwrap();
        assert_eq!(doc.generated_at, "sentinel", "端点没变时不应重写清单");

        // 两个同角色实例互换 active：llm 仍是规范端口 8102，两个备用实例的
        // 分配顺序不变，端点集合没变，清单也不该重写。
        install_all(&state, &[], &[("llm", &llm_b)]);
        write_endpoints_manifest(&state, &roles).unwrap();
        let doc: EndpointsManifest = launcher_core::state::read_json(&path).unwrap();
        assert_eq!(doc.generated_at, "sentinel", "端点集合没变时不应重写清单");
        assert_eq!(
            doc.endpoints.get("llm").map(String::as_str),
            Some("http://127.0.0.1:8102")
        );

        // 卸载退居备用段的 @dev 后只剩 DexKit 一个非 active 实例，它前移到
        // 18101：端点集合变化，必须重写。
        state.remove_instance(&llm_b.instance_id).unwrap();
        // 卸载后 active 槽会补位到剩下的 @stable（与 fill_vacant_active 一致）。
        install_all(&state, &[], &[("llm", &llm_a)]);
        write_endpoints_manifest(&state, &roles).unwrap();
        let doc: EndpointsManifest = launcher_core::state::read_json(&path).unwrap();
        assert_ne!(doc.generated_at, "sentinel", "端点变化后必须重写");
        assert_eq!(
            doc.endpoints.get("dexkit").map(String::as_str),
            Some("http://127.0.0.1:18101")
        );
    }

    /// 只有 shell 子进程拿到 DOUNAI_ENDPOINTS_FILE，且指向 state/endpoints.json。
    #[test]
    fn only_shell_processes_receive_endpoints_manifest_env() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(
            InstallMode::CurrentUser,
            dir.path().join("app"),
            dir.path().join("data"),
        )
        .unwrap();
        let mut env = BTreeMap::new();
        inject_endpoints_env(&mut env, Role::Shell, &paths);
        let expected = endpoints_manifest_path(&paths)
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            env.get(ENDPOINTS_ENV).map(String::as_str),
            Some(expected.as_str())
        );
        for role in [Role::Input, Role::Llm, Role::Output, Role::Auxiliary] {
            let mut env = BTreeMap::new();
            inject_endpoints_env(&mut env, role, &paths);
            assert!(
                !env.contains_key(ENDPOINTS_ENV),
                "{role:?} 不该注入清单路径"
            );
        }
    }

    #[test]
    fn paths_are_constructible_from_two_roots() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(
            InstallMode::CurrentUser,
            dir.path().join("app"),
            dir.path().join("data"),
        )
        .unwrap();
        assert_ne!(paths.install_root, paths.data_root);
    }
}
