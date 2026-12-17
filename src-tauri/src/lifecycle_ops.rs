//! M3 启动编排：把 v2 实例、manifest 与环境引擎拼成 `StartRequest`。
//!
//! 本模块不碰 Tauri，也不启动进程；`Supervisor::start` 的调用留在命令面。
//! 这样端口选择、占位符展开、目录确认门禁与契约探测地址都能离线断言。

use std::collections::BTreeMap;
use std::path::PathBuf;

use launcher_core::lifecycle::RolesDoc;
use launcher_core::m2::endpoints::{
    build_endpoints, is_dexkit_module, EndpointsDoc, DEXKIT_CANONICAL_PORT,
};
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
    // 总装层靠端点清单找到上游。路径由启动器持有，前端不自己猜端口。
    // 只对 shell 注入：数据面模块不需要读别人的端点，避免无谓暴露路径。
    if instance.role == Role::Shell {
        env.insert(
            "DOUNAI_ENDPOINTS_FILE".into(),
            endpoints_file(&state.paths).to_string_lossy().into_owned(),
        );
    }
    prepend_python_path(&mut env, &module_dir);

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
        .map(|h| format!("http://127.0.0.1:{port}{}", h.path))
        .or_else(|| dexkit_health_url(instance, port));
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

/// active 实例用规范端口；DexKit 的字典序首个实例占第四个上游的规范端口
/// 8104；其余实例按字典序分配备用端口段。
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
    // DexKit 是第四个上游：规范端口 8104 分给字典序首个 DexKit 实例，
    // 与端点清单的选取口径一致；普通 auxiliary 仍从 18101 起分配。
    let mut dexkit_ids: Vec<&str> = instances
        .iter()
        .filter(|i| i.role == Role::Auxiliary && is_dexkit_module(&i.module_id))
        .map(|i| i.instance_id.as_str())
        .collect();
    dexkit_ids.sort_unstable();
    if let Some(primary) = dexkit_ids.first() {
        if !used.contains(&DEXKIT_CANONICAL_PORT) {
            used.push(DEXKIT_CANONICAL_PORT);
            out.insert((*primary).to_string(), Some(DEXKIT_CANONICAL_PORT));
        }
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

/// 启动集合按「四个上游 + 总装」分层排序：
/// 输入 → 模型 → 输出 → DexKit → 总装 → 其他旁路；同层按 instance_id 稳定排序。
///
/// 先用 role 拓扑校验角色依赖合法，再按层级归位。auxiliary 没有依赖，
/// 纯拓扑会把它排在模型之前；DexKit 作为第四个上游固定落在输出之后、总装之前。
pub fn ordered_instances(
    roles: &RolesDoc,
    instances: Vec<Instance>,
) -> Result<Vec<Instance>, String> {
    let mut wanted: Vec<Role> = instances.iter().map(|i| i.role).collect();
    wanted.sort_by_key(|r| format!("{:?}", r));
    wanted.dedup_by_key(|r| *r);
    let _order = launcher_core::lifecycle::startup_order(roles, &wanted)
        .map_err(|e| format!("roles 拓扑排序失败：{e}"))?;
    let mut out: Vec<Instance> = instances;
    out.sort_by(|a, b| {
        launcher_layer_rank(a)
            .cmp(&launcher_layer_rank(b))
            .then_with(|| a.instance_id.cmp(&b.instance_id))
    });
    Ok(out)
}

/// 启动与默认链路的展示层级：四个上游依次在前，总装随后，其他旁路最后。
fn launcher_layer_rank(instance: &Instance) -> u8 {
    match instance.role {
        Role::Input => 0,
        Role::Llm => 1,
        Role::Output => 2,
        Role::Auxiliary if is_dexkit_module(&instance.module_id) => 3,
        Role::Shell => 4,
        Role::Auxiliary => 5,
    }
}

/// DexKit 虽然在契约里仍是辅助角色，但启动器按第四个上游探测 `/v1/health`。
fn dexkit_health_url(instance: &Instance, port: u16) -> Option<String> {
    (instance.role == Role::Auxiliary && is_dexkit_module(&instance.module_id))
        .then(|| format!("http://127.0.0.1:{port}/v1/health"))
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

/* ------------------------------------------------------------------ */
/* 运行时端点清单                                                      */
/* ------------------------------------------------------------------ */

/// 端点清单落盘路径。与 installed.json 同目录，由启动器独占写。
pub fn endpoints_file(paths: &Paths) -> PathBuf {
    paths.state_dir().join("endpoints.json")
}

/// 按当前实例与 active 槽重建并原子写入端点清单。
///
/// 失败不吞：清单一写错，Dounai 会连到旧地址，宁可让操作报错让人看见。
/// 无实例时不写空清单——Dounai 侧没有清单时保留默认值，比写一份空表更安全。
pub fn refresh_endpoints(state: &AppStateV2, roles: &RolesDoc) -> Result<(), String> {
    let instances = all_instances(state);
    if instances.is_empty() {
        return Ok(());
    }
    let ports = assign_ports(state, roles, &instances);
    let doc = state.with_installed(|installed| {
        build_endpoints(installed, roles, &instances, &ports, utc_now())
    });
    doc.validate()
        .map_err(|error| format!("端点清单自检失败：{error}"))?;
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| format!("序列化端点清单失败：{e}"))?;
    launcher_core::state::write_bytes_atomic(&endpoints_file(&state.paths), &bytes)
        .map_err(|e| format!("写端点清单失败：{e}"))
}

/// 启动器初始化时的刷新入口：角色表编译期内嵌，尚无需 Supervisor。
pub fn refresh_endpoints_startup(state: &AppStateV2) -> Result<(), String> {
    let roles = RolesDoc::embedded().map_err(|e| format!("角色表解析失败：{e}"))?;
    refresh_endpoints(state, &roles)
}

/// 读取并校验端点清单。文件不存在时返回 None，调用方据此保留本地设置。
pub fn load_endpoints(paths: &Paths) -> Result<Option<EndpointsDoc>, String> {
    let path = endpoints_file(paths);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读取端点清单失败：{e}"))?;
    let doc: EndpointsDoc =
        serde_json::from_str(&text).map_err(|e| format!("端点清单不是合法 JSON：{e}"))?;
    doc.validate()
        .map_err(|error| format!("端点清单校验失败：{error}"))?;
    Ok(Some(doc))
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

    /// 端点清单是给 Dounai 的跨仓契约：schema_version=1、generated_at 合法、
    /// 键只用 input/llm/output/dexkit；active 取规范端口，DexKit 作为第四个上游
    /// 取保留端口 8104，其他 auxiliary 仍从 18101 起分配备用端口。
    #[test]
    fn endpoints_manifest_lists_active_roles_and_dexkit_canonical_port() {
        let (_dir, state) = state();
        let roles = launcher_core::lifecycle::embedded_roles().unwrap();
        let input = demo_instance("local/dounai-input@local", Role::Input);
        let llm = demo_instance("local/omninexus@local", Role::Llm);
        let output = demo_instance("local/moodvoice@local", Role::Output);
        let shell = named_instance("local/dounai-ui@local", "local/dounai-ui", Role::Shell);
        let notes = named_instance("local/aux-notes@local", "local/aux-notes", Role::Auxiliary);
        let dexkit = named_instance("local/dexkit@local", "local/dexkit", Role::Auxiliary);
        install_all(
            &state,
            &[&input, &llm, &output, &shell, &notes, &dexkit],
            &[("input", &input), ("llm", &llm), ("output", &output)],
        );

        refresh_endpoints(&state, &roles).unwrap();
        assert_eq!(
            endpoints_file(&state.paths),
            state.paths.state_dir().join("endpoints.json")
        );
        let doc = load_endpoints(&state.paths).unwrap().unwrap();
        assert_eq!(doc.schema_version, 1);
        assert!(launcher_core::m2::parse_utc(&doc.generated_at).is_some());
        assert_eq!(doc.url("input"), Some("http://127.0.0.1:8101/"));
        assert_eq!(doc.url("llm"), Some("http://127.0.0.1:8102/"));
        assert_eq!(doc.url("output"), Some("http://127.0.0.1:8103/"));
        assert_eq!(doc.url("dexkit"), Some("http://127.0.0.1:8104/"));
        assert!(
            doc.endpoints
                .keys()
                .all(|k| ["input", "llm", "output", "dexkit"].contains(&k.as_str())),
            "Dounai 只接受这四个键：{:?}",
            doc.endpoints.keys().collect::<Vec<_>>()
        );
    }

    /// DexKit 占第四个上游的规范端口 8104；多个实例时字典序首个占 8104，
    /// 其余退到备用端口段，卸载首个后端点重写到接替者。
    #[test]
    fn endpoints_follow_port_assignment() {
        let (_dir, state) = state();
        let roles = launcher_core::lifecycle::embedded_roles().unwrap();
        let llm_a = named_instance("dounai/omninexus@stable", "dounai/omninexus", Role::Llm);
        let llm_b = named_instance("dounai/omninexus@dev", "dounai/omninexus", Role::Llm);
        let dex_a = named_instance("local/dexkit@a", "local/dexkit", Role::Auxiliary);
        let dex_b = named_instance("local/dexkit@b", "local/dexkit", Role::Auxiliary);
        install_all(
            &state,
            &[&llm_a, &llm_b, &dex_a, &dex_b],
            &[("llm", &llm_a)],
        );

        let all = all_instances(&state);
        let ports = assign_ports(&state, &roles, &all);
        assert_eq!(ports.get("dounai/omninexus@stable"), Some(&Some(8102)));
        assert_eq!(ports.get("dounai/omninexus@dev"), Some(&Some(18101)));
        assert_eq!(ports.get("local/dexkit@a"), Some(&Some(8104)));
        assert_eq!(ports.get("local/dexkit@b"), Some(&Some(18102)));

        refresh_endpoints(&state, &roles).unwrap();
        let doc = load_endpoints(&state.paths).unwrap().unwrap();
        assert_eq!(doc.url("llm"), Some("http://127.0.0.1:8102/"));
        assert_eq!(doc.url("dexkit"), Some("http://127.0.0.1:8104/"));
        assert!(doc.url("input").is_none());
        assert!(doc.url("output").is_none());

        // 卸载字典序靠前的 DexKit 后，@b 接替 8104，清单必须跟着重写。
        state.remove_instance("local/dexkit@a").unwrap();
        refresh_endpoints(&state, &roles).unwrap();
        let doc = load_endpoints(&state.paths).unwrap().unwrap();
        assert_eq!(doc.url("dexkit"), Some("http://127.0.0.1:8104/"));
    }

    /// 默认链路按四个上游 + 总装的层级排序：DexKit 在输出之后、总装之前，
    /// 其他旁路排在总装之后；普通 auxiliary 不抢 DexKit 的规范端口。
    #[test]
    fn dexkit_is_fourth_upstream_in_port_assignment_and_chain_order() {
        let (_dir, state) = state();
        let roles = launcher_core::lifecycle::embedded_roles().unwrap();
        let input = demo_instance("local/dounai-input@local", Role::Input);
        let llm = demo_instance("local/omninexus@local", Role::Llm);
        let output = demo_instance("local/moodvoice@local", Role::Output);
        let shell = named_instance("local/dounai-ui@local", "local/dounai-ui", Role::Shell);
        let notes = named_instance("local/aux-notes@local", "local/aux-notes", Role::Auxiliary);
        let dexkit = named_instance("local/dexkit@local", "local/dexkit", Role::Auxiliary);
        install_all(
            &state,
            &[&shell, &notes, &dexkit, &output, &llm, &input],
            &[("input", &input), ("llm", &llm), ("output", &output)],
        );

        let all = all_instances(&state);
        let ports = assign_ports(&state, &roles, &all);
        assert_eq!(ports.get("local/dexkit@local"), Some(&Some(8104)));
        assert_eq!(ports.get("local/aux-notes@local"), Some(&Some(18101)));
        assert_eq!(ports.get("local/dounai-ui@local"), Some(&None));

        let ordered = ordered_instances(&roles, all).unwrap();
        let ids: Vec<&str> = ordered.iter().map(|i| i.instance_id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "local/dounai-input@local",
                "local/omninexus@local",
                "local/moodvoice@local",
                "local/dexkit@local",
                "local/dounai-ui@local",
                "local/aux-notes@local",
            ]
        );
    }

    /// DexKit 的健康探测路径是 `/v1/health`；其他 auxiliary 仍不探测。
    #[test]
    fn dexkit_health_probe_uses_v1_health() {
        let dexkit = named_instance("local/dexkit@local", "local/dexkit", Role::Auxiliary);
        let notes = named_instance("local/aux-notes@local", "local/aux-notes", Role::Auxiliary);
        assert_eq!(
            dexkit_health_url(&dexkit, 8104).as_deref(),
            Some("http://127.0.0.1:8104/v1/health")
        );
        assert!(dexkit_health_url(&notes, 18101).is_none());
    }

    /// 只有 shell 子进程拿到 DOUNAI_ENDPOINTS_FILE，且指向 state/endpoints.json。
    #[test]
    fn only_shell_processes_receive_endpoints_manifest_env() {
        let (_dir, state) = state();
        let roles = launcher_core::lifecycle::embedded_roles().unwrap();
        let shell = named_instance("dounai/dounai-ui@stable", "dounai/dounai-ui", Role::Shell);
        let dir = package_dir(&state.paths, &shell.instance_id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(MANIFEST_FILE),
            include_str!("../../contracts/examples/dounai-ui.v2.json"),
        )
        .unwrap();
        install_all(&state, &[&shell], &[]);

        let plan = build_start_request(&state, &shell, None, &roles).unwrap();
        let expected = endpoints_file(&state.paths).to_string_lossy().into_owned();
        assert_eq!(
            plan.request.spec.env.get("DOUNAI_ENDPOINTS_FILE"),
            Some(&expected)
        );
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
