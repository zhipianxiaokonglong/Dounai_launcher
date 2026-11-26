//! 生命周期运行时：退出监视、后台探测与状态事件。
//! 命令面只读内存快照，不在调用线程发 HTTP。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};
use std::path::PathBuf;
use std::process::Child;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use launcher_core::lifecycle::{
    startup_order, LifecycleState, Phase, ProbeState, RolesDoc, Snapshot,
};
use launcher_core::m2::contract_probe::{evaluate, Compatibility};
use launcher_core::manifest::Role;
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter};

use crate::diag_log::{self, SharedLog};
use crate::process::win::{SpawnSpec, WinProcess};
use crate::usage::{UsageBoard, UsageSnapshot};

pub const EVENT_NAME: &str = "lifecycle-changed";
/// 每轮采样的全量快照。按实例逐个推会让一次 tick 变成 N 条事件。
pub const EVENT_USAGE: &str = "usage-updated";
pub const GRACEFUL_TIMEOUT: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Serialize)]
pub struct LifecycleEvent {
    pub instance_id: String,
    pub phase: Phase,
    pub pid: Option<u32>,
    pub health: ProbeState,
    pub contract: ProbeState,
    pub exit_code: Option<i32>,
    pub last_error: Option<String>,
}

/// 容器实例的启动参数。与 `SpawnSpec` 互斥：有值就走 docker，没有就走 native。
///
/// 构造时已把端口映射、挂载、token 与镜像 tag 全部拼好；运行时只做
/// `docker run` 与轮询，不再读 manifest。
#[derive(Debug, Clone)]
pub struct ContainerLaunch {
    pub engine: crate::docker::DockerEngine,
    pub container: String,
    pub image: String,
    pub host_port: u16,
    pub internal_port: u16,
    pub volumes: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
    /// 契约探测需要 Bearer token 时的值。变量名在 env 里，这里存值。
    pub probe_token: Option<String>,
    /// 日志目录，供 `docker logs` 落盘。
    pub log_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct StartRequest {
    pub instance_id: String,
    pub role: Role,
    pub spec: SpawnSpec,
    /// Some 表示容器实例；此时 `spec` 仅作占位，不用于 spawn。
    pub container: Option<ContainerLaunch>,
    /// shell 与 auxiliary 为 None，不设健康门禁。
    pub health_url: Option<String>,
    pub contract_url: Option<String>,
    /// 单次 HTTP 请求的超时。
    pub timeout_ms: u64,
    /// 从 spawn 到「health 必须通过」的总预算；超了只判「没起来」，不杀进程。
    pub startup_budget_ms: u64,
    /// 实例日志目录；为 None 时不落盘。
    pub log_dir: Option<PathBuf>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_child(slot: &Arc<Mutex<Option<Child>>>) -> MutexGuard<'_, Option<Child>> {
    slot.lock().unwrap_or_else(|e| e.into_inner())
}

/// 存活判定的统一入口。native 靠 Child::try_wait，容器靠 `docker inspect` 轮询。
/// watcher 与 probe 都只认这个枚举，不各自区分引擎。
#[derive(Clone)]
enum AliveSlot {
    Native(Arc<Mutex<Option<Child>>>),
    Container(crate::docker::DockerEngine, String),
}

impl AliveSlot {
    fn alive(&self) -> bool {
        match self {
            Self::Native(slot) => lock_child(slot).is_some(),
            Self::Container(engine, name) => engine.is_running(name),
        }
    }

    /// 退出后清掉容器本体。native 由 Child 与 Job Object 自行回收，无需处理。
    fn cleanup_exited(&self) {
        if let Self::Container(engine, name) = self {
            let _ = engine.remove(name);
        }
    }

    /// 退出轮询。native 只在状态切换那一轮返回 Some，容器在停止后返回 Some。
    fn poll_exit(&self) -> Option<Option<i32>> {
        match self {
            Self::Native(slot) => {
                let mut guard = lock_child(slot);
                match guard.as_mut() {
                    Some(child) => match child.try_wait() {
                        Ok(Some(status)) => {
                            *guard = None;
                            Some(status.code())
                        }
                        Ok(None) => None,
                        Err(_) => {
                            *guard = None;
                            Some(None)
                        }
                    },
                    None => Some(None),
                }
            }
            Self::Container(engine, name) => {
                if engine.is_running(name) {
                    None
                } else {
                    Some(engine.exit_code(name))
                }
            }
        }
    }
}

fn emit_snapshot(app: &AppHandle, id: &str, snapshot: Option<&Snapshot>) {
    let Some(snap) = snapshot else { return };
    let event = LifecycleEvent {
        instance_id: id.to_string(),
        phase: snap.phase,
        // 容器实例 attach 时用 0 占位；0 不是合法宿主 pid，界面按「无 pid」显示。
        pid: snap.pid.filter(|pid| *pid != 0),
        health: snap.health,
        contract: snap.contract,
        exit_code: snap.exit_code,
        last_error: snap.last_error.clone(),
    };
    let _ = app.emit(EVENT_NAME, event);
}

/// 撤销外部标记时专用：这个实例可能从来没被启动器托管过，状态机里根本
/// 没有它的条目。此时 `broadcast` 取到的快照是 None，通用 `emit_snapshot`
/// 会直接返回——后端标记已经摘了，前端却收不到任何事件，卡片永远停在
/// 「外部启动」。没有快照本身就是「未运行」，要显式把这句话送出去。
fn emit_stopped(app: &AppHandle, id: &str) {
    let event = LifecycleEvent {
        instance_id: id.to_string(),
        phase: Phase::Stopped,
        pid: None,
        health: ProbeState::Pending,
        contract: ProbeState::Pending,
        exit_code: None,
        last_error: None,
    };
    let _ = app.emit(EVENT_NAME, event);
}

/// 进程表之外、由外部启动但健康端点已通的实例（上游 D-4）。
///
/// 这些服务不在 Job Object 里，启动器既不该重复拉起，也无权停止。
/// 只在内存里标记，不落盘；下次启动前会重新探测，探不通就清掉标记。
fn external_snapshot(id: &str) -> Snapshot {
    Snapshot {
        instance_id: id.to_string(),
        phase: Phase::Running,
        ticket: 0,
        pid: None,
        health: ProbeState::Healthy,
        // 只探了 health，契约一致性未知，不冒充 Healthy。
        contract: ProbeState::NotChecked,
        exit_code: None,
        last_error: None,
    }
}

pub struct Supervisor {
    lifecycle: Arc<Mutex<LifecycleState>>,
    processes: Mutex<BTreeMap<String, WinProcess>>,
    /// 容器实例句柄。与 processes 互斥：一个实例只会进其中一张表。
    containers: Mutex<BTreeMap<String, ContainerLaunch>>,
    roles_by_instance: Mutex<BTreeMap<String, Role>>,
    external: Mutex<BTreeSet<String>>,
    /// 外部实例连续探不到的次数。外部进程退出没有任何事件通知，
    /// 只能靠轮询发现；单次超时可能只是服务忙，两轮才算真没了。
    external_misses: Mutex<BTreeMap<String, u8>>,
    /// 每实例一份日志句柄，watcher 与探测线程共用。
    logs: Mutex<BTreeMap<String, SharedLog>>,
    /// 包住 begin_start 到进程登记，状态机本身不代替临界区。
    start_lock: Mutex<()>,
    /// 资源占用的历史与差分基准。只在内存里，进程生命周期之外不落盘。
    usage: UsageBoard,
    roles: RolesDoc,
    app: AppHandle,
}

impl Supervisor {
    pub fn new(app: AppHandle) -> Result<Self, String> {
        let roles = launcher_core::lifecycle::embedded_roles().map_err(|e| e.to_string())?;
        Ok(Self {
            lifecycle: Arc::new(Mutex::new(LifecycleState::default())),
            processes: Mutex::new(BTreeMap::new()),
            containers: Mutex::new(BTreeMap::new()),
            roles_by_instance: Mutex::new(BTreeMap::new()),
            external: Mutex::new(BTreeSet::new()),
            external_misses: Mutex::new(BTreeMap::new()),
            logs: Mutex::new(BTreeMap::new()),
            start_lock: Mutex::new(()),
            usage: UsageBoard::new(),
            roles,
            app,
        })
    }

    /// 采样一轮并把快照推给界面。
    ///
    /// 先拷 id 再逐个取读数：`stop()` 会持 `processes` 锁跑 taskkill（最长
    /// `GRACEFUL_TIMEOUT`），整轮持锁会把采样卡在停止那一下。真正的写操作在
    /// 无进程运行时直接返回，不调任何 Win32——空载时这个线程只是每 2 秒醒一次。
    pub fn sample_once(&self) -> Option<UsageSnapshot> {
        let ids: Vec<String> = lock(&self.processes).keys().cloned().collect();
        let mut alive: BTreeMap<String, Option<crate::process::win::UsageRaw>> = BTreeMap::new();
        for id in ids {
            let outcome = {
                let processes = lock(&self.processes);
                match processes.get(&id) {
                    // `Some(None)` 表示进程活着但读不到（权限不够）：仍要占位，
                    // 好让界面写「—」而不是把这一行从表里删掉。
                    Some(process) if process.is_alive() => Some(process.usage().ok()),
                    _ => None,
                }
            };
            if let Some(raw) = outcome {
                alive.insert(id, raw);
            }
        }
        // 容器进程在 WSL2 VM 里，Job Object 采不到。按「活着但读不到」占位，
        // 界面显示「—」，与外部实例同口径；容器已退出则不占位。
        let container_ids: Vec<String> = lock(&self.containers)
            .iter()
            .filter(|(_, c)| c.engine.is_running(&c.container))
            .map(|(id, _)| id.clone())
            .collect();
        for id in container_ids {
            alive.insert(id, None);
        }

        if alive.is_empty() && self.usage.is_empty() {
            return None;
        }
        self.usage.record(&alive, Instant::now());
        let snapshot = self.usage.snapshot();
        let _ = self.app.emit(EVENT_USAGE, &snapshot);
        Some(snapshot)
    }

    /// 命令面用的只读副本：纯内存读，不发 HTTP、不碰磁盘。
    pub fn usage_snapshot(&self) -> UsageSnapshot {
        self.usage.snapshot()
    }

    pub fn state(&self) -> Arc<Mutex<LifecycleState>> {
        self.lifecycle.clone()
    }

    /// 视图用快照：进程表加上外部已运行的实例。
    pub fn snapshot(&self) -> BTreeMap<String, Snapshot> {
        let mut map = lock(&self.lifecycle).snapshot();
        for id in lock(&self.external).iter() {
            map.insert(id.clone(), external_snapshot(id));
        }
        map
    }

    /// 只看自己拉起的进程。卸载、一键停止等写操作用这个口径，
    /// 外部实例不算「由我管理」，启动器无权停掉别人的进程。
    pub fn running(&self) -> BTreeSet<String> {
        lock(&self.lifecycle).running()
    }

    pub fn is_external(&self, id: &str) -> bool {
        lock(&self.external).contains(id)
    }

    /// 这个实例的进程是不是由启动器拉起、且仍活着。
    ///
    /// 与 `running()` 的区别：状态机可能已经把它判成 Failed（探测超时或
    /// 启动即退出），进程却还活着。停止与「别再拉起一个」都要按这个口径判断。
    ///
    /// 死句柄必须在这里摘掉：进程自己退出后没人清进程表，`contains_key`
    /// 就会一直为真，界面点「启动」被挡成「进程还在运行」，却又不给停止按钮。
    pub fn owns(&self, id: &str) -> bool {
        {
            let containers = lock(&self.containers);
            if let Some(container) = containers.get(id) {
                if container.engine.is_running(&container.container) {
                    return true;
                }
            }
        }
        let mut processes = lock(&self.processes);
        match processes.get(id) {
            Some(process) if process.is_alive() => true,
            Some(_) => {
                processes.remove(id);
                false
            }
            None => false,
        }
    }

    /// 探测超时之后进程其实一直健康：把状态收回到 Running。
    ///
    /// 不这样做的话，界面会一直显示失败，用户再点「启动」又会被判成
    /// 「外部启动」，于是既不能停也不能重启。
    pub fn recover(&self, id: &str) -> Option<Snapshot> {
        if !self.owns(id) {
            return None;
        }
        let snap = {
            let mut state = lock(&self.lifecycle);
            state.mark_recovered(id).ok()?;
            state.get(id).cloned()
        };
        emit_snapshot(&self.app, id, snap.as_ref());
        snap
    }

    pub fn mark_external(&self, id: &str) {
        // 自己持有进程时绝不标外部：那会连带丢掉停止权，
        // 出现「启动器拉起的进程被当成别人的进程」这种自相矛盾的状态。
        if self.owns(id) {
            return;
        }
        lock(&self.external).insert(id.to_string());
        lock(&self.external_misses).remove(id);
        let snap = external_snapshot(id);
        emit_snapshot(&self.app, id, Some(&snap));
    }

    pub fn clear_external(&self, id: &str) {
        lock(&self.external).remove(id);
        lock(&self.external_misses).remove(id);
    }

    /// 当前被标成「外部运行」的实例。外部探测线程按这份名单逐个探活。
    pub fn external_ids(&self) -> Vec<String> {
        lock(&self.external).iter().cloned().collect()
    }

    /// 记一次探不到。返回累计次数，调用方按阈值决定是否摘标记。
    pub fn note_external_miss(&self, id: &str) -> u8 {
        let mut misses = lock(&self.external_misses);
        let count = misses.entry(id.to_string()).or_insert(0);
        *count = count.saturating_add(1);
        *count
    }

    /// 探到了就把欠账清零，避免「两次失败之间夹一次成功」也被判死。
    pub fn note_external_hit(&self, id: &str) {
        lock(&self.external_misses).remove(id);
    }

    /// 把某个实例的当前快照推给界面。外部实例退出后靠它把「未运行」送出去。
    ///
    /// 状态机里没有这个实例时不能沉默：外部启动的实例往往只存在于
    /// `external` 集合里，摘掉标记后 `snapshot()` 就查无此人了。
    pub fn broadcast(&self, id: &str) {
        match self.snapshot().get(id).cloned() {
            Some(snap) => emit_snapshot(&self.app, id, Some(&snap)),
            None => emit_stopped(&self.app, id),
        }
    }

    /// 启动前一次性短探：端口上已有健康服务就不重复拉起（上游 D-4）。
    ///
    /// 与后台探测分开：这里只发一次请求、不轮询，避免点「启动」先等几秒。
    /// 探测失败一律返回 false，交由正常启动路径处理，不吞掉真实错误。
    pub fn probe_external_once(url: &str, timeout_ms: u64) -> bool {
        let client = match reqwest::blocking::Client::builder()
            .timeout(Duration::from_millis(timeout_ms.clamp(100, 1500)))
            .build()
        {
            Ok(client) => client,
            Err(_) => return false,
        };
        match probe_get(&client, url) {
            Some(response) => {
                let healthy = response.status().is_success();
                drain_response(response);
                healthy
            }
            None => false,
        }
    }

    pub fn roles(&self) -> &RolesDoc {
        &self.roles
    }

    /// 返回进入 Starting 的快照；health 与契约探测在后台收敛。
    pub fn start(&self, request: StartRequest) -> Result<Snapshot, String> {
        let _critical = lock(&self.start_lock);
        let id = request.instance_id.clone();
        let log = self.open_log(&id, request.log_dir.as_deref());

        let ticket = {
            let mut state = lock(&self.lifecycle);
            let ticket = state.allocate_ticket();
            state.begin_start(&id, ticket).map_err(|e| e.to_string())?;
            ticket
        };
        // 状态机接受之后才记「start」：并发点击被 AlreadyStarting 挡掉的那些
        // 请求不该在日志里留下看似真的启动记录。
        if let Some(log) = &log {
            let target = match &request.container {
                Some(c) => format!("container={} image={}", c.container, c.image),
                None => format!("program={}", request.spec.program.display()),
            };
            diag_log::write(
                log,
                "lifecycle",
                &format!(
                    "start role={:?} {target} health={}",
                    request.role,
                    request.health_url.as_deref().unwrap_or("-")
                ),
            );
        }

        // 两条路径共用后面的状态机、watcher 与 probe；差异只在 spawn 与存活判定。
        let (pid, alive, container): (u32, AliveSlot, Option<ContainerLaunch>) =
            match &request.container {
                Some(c) => {
                    let mut args = crate::docker::run_args(
                        &c.container,
                        &c.image,
                        c.host_port,
                        c.internal_port,
                        &c.volumes,
                        &c.env,
                    );
                    let run = c
                        .engine
                        .run(&args)
                        .map_err(|e| e.to_string());
                    // run_args 的实参要借用 args，这里补一次类型标注避免推断歧义。
                    let _ = &mut args;
                    match run {
                        Ok(container_id) => {
                            if let Some(log) = &log {
                                diag_log::write(
                                    log,
                                    "lifecycle",
                                    &format!("container started id={container_id}"),
                                );
                            }
                            // 容器没有宿主 pid；attach_process 用 0 占位，快照随后清空。
                            (
                                0,
                                AliveSlot::Container(c.engine.clone(), c.container.clone()),
                                Some(c.clone()),
                            )
                        }
                        Err(error) => {
                            if let Some(log) = &log {
                                diag_log::write(log, "lifecycle", &format!("run failed: {error}"));
                            }
                            let mut state = lock(&self.lifecycle);
                            let _ = state.mark_failed(&id, ticket, &error);
                            emit_snapshot(&self.app, &id, state.get(&id));
                            return Err(error);
                        }
                    }
                }
                None => {
                    let mut process = match WinProcess::spawn(&request.spec) {
                        Ok(process) => process,
                        Err(error) => {
                            if let Some(log) = &log {
                                diag_log::write(log, "lifecycle", &format!("spawn failed: {error}"));
                            }
                            let mut state = lock(&self.lifecycle);
                            let _ = state.mark_failed(&id, ticket, &error.to_string());
                            emit_snapshot(&self.app, &id, state.get(&id));
                            return Err(error.to_string());
                        }
                    };
                    let pid = process.pid;
                    if let Some(log) = &log {
                        diag_log::write(log, "lifecycle", &format!("spawned pid={pid}"));
                        if let Some((stdout, stderr)) = process.take_output() {
                            spawn_pump(log.clone(), "stdout", stdout);
                            spawn_pump(log.clone(), "stderr", stderr);
                        }
                    }
                    let slot = process.watcher_slot();
                    lock(&self.processes).insert(id.clone(), process);
                    (pid, AliveSlot::Native(slot), None)
                }
            };

        {
            let mut state = lock(&self.lifecycle);
            state
                .attach_process(&id, ticket, pid)
                .map_err(|e| e.to_string())?;
        }
        self.spawn_watcher(&id, ticket, alive.clone(), log.clone());
        self.spawn_probe(&id, ticket, &request, alive, log.clone());
        if let Some(container) = container {
            lock(&self.containers).insert(id.clone(), container);
        }
        lock(&self.roles_by_instance).insert(id.clone(), request.role);
        if let Some(log) = log {
            lock(&self.logs).insert(id.clone(), log);
        }
        // 真正接管成功，外部标记失效。
        self.clear_external(&id);

        let snapshot = {
            let state = lock(&self.lifecycle);
            let snap = state.get(&id).cloned();
            emit_snapshot(&self.app, &id, snap.as_ref());
            snap
        };
        snapshot.ok_or_else(|| "状态机缺少刚登记的实例".into())
    }

    /// 打开（或复用）实例日志。目录不可写时退化为不落盘，不阻断启动。
    fn open_log(&self, id: &str, dir: Option<&std::path::Path>) -> Option<SharedLog> {
        if let Some(existing) = lock(&self.logs).get(id) {
            return Some(existing.clone());
        }
        let dir = dir?;
        diag_log::open_shared(dir).ok()
    }

    fn log_line(&self, id: &str, scope: &str, message: &str) {
        let log = lock(&self.logs).get(id).cloned();
        if let Some(log) = log {
            diag_log::write(&log, scope, message);
        }
    }

    pub fn stop(&self, id: &str) -> Result<Snapshot, String> {
        if self.is_external(id) {
            return Err(format!(
                "实例 {id} 由外部启动，启动器无权停止；请在原进程里关闭"
            ));
        }
        let ticket = {
            let mut state = lock(&self.lifecycle);
            state.begin_stop(id).map_err(|e| e.to_string())?;
            state.get(id).map(|s| s.ticket).unwrap_or(0)
        };
        self.log_line(id, "lifecycle", "stop requested");

        let is_container = lock(&self.containers).contains_key(id);
        let outcome: Result<(), String> = if is_container {
            let container = lock(&self.containers).get(id).cloned();
            match container {
                Some(c) => c
                    .engine
                    .stop(&c.container, GRACEFUL_TIMEOUT.as_secs() as u8)
                    .and_then(|_| c.engine.remove(&c.container))
                    .map_err(|e| e.to_string()),
                None => Ok(()),
            }
        } else {
            let processes = lock(&self.processes);
            match processes.get(id) {
                // 已退出的句柄不必再 taskkill：那只会拿到「找不到进程」，
                // 把一个早就结束的实例报成停止失败。
                Some(process) if process.is_alive() => {
                    process.stop_graceful(GRACEFUL_TIMEOUT).map_err(|e| e.to_string())
                }
                _ => Ok(()),
            }
        };
        lock(&self.processes).remove(id);
        lock(&self.containers).remove(id);
        // 停止即抹掉占用历史：留着上一轮的数值等于把旧读数冒充当前占用。
        self.usage.forget(id);
        match &outcome {
            Ok(()) => self.log_line(id, "lifecycle", "stopped"),
            Err(error) => self.log_line(id, "lifecycle", &format!("stop failed: {error}")),
        }

        let snapshot = {
            let mut state = lock(&self.lifecycle);
            match &outcome {
                Ok(()) => state.mark_stopped(id, ticket),
                Err(error) => {
                    let _ = state.mark_failed(id, ticket, &error.to_string());
                }
            }
            let snap = state.get(id).cloned();
            emit_snapshot(&self.app, id, snap.as_ref());
            snap
        };
        match outcome {
            Ok(()) => snapshot.ok_or_else(|| "状态机缺少刚停止的实例".into()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// 按拓扑逆序停；退出钩子复用同一入口。
    pub fn stop_all(&self) -> Vec<Snapshot> {
        let running = self.running();
        let all = [
            Role::Input,
            Role::Llm,
            Role::Output,
            Role::Shell,
            Role::Auxiliary,
        ];
        let order = startup_order(&self.roles, &all).unwrap_or_default();
        let role_of = lock(&self.roles_by_instance).clone();
        let mut ids: Vec<String> = Vec::new();
        for role in order.iter().rev() {
            for (id, instance_role) in &role_of {
                if instance_role == role && running.contains(id) {
                    ids.push(id.clone());
                }
            }
        }
        for id in &running {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        // 探测超时被判 Failed、进程却还活着的实例不在 running() 里：
        // 一键停止同样要收掉，否则退出时只能靠 Job 兜底。
        let owned: Vec<String> = lock(&self.processes)
            .iter()
            .filter(|(_, process)| process.is_alive())
            .map(|(id, _)| id.clone())
            .collect();
        for id in owned {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let containers: Vec<String> = lock(&self.containers)
            .iter()
            .filter(|(_, c)| c.engine.is_running(&c.container))
            .map(|(id, _)| id.clone())
            .collect();
        for id in containers {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids.iter().filter_map(|id| self.stop(id).ok()).collect()
    }

    fn spawn_watcher(
        &self,
        id: &str,
        ticket: u64,
        slot: AliveSlot,
        log: Option<SharedLog>,
    ) {
        let state = self.lifecycle.clone();
        let app = self.app.clone();
        let id = id.to_string();
        std::thread::spawn(move || loop {
            let outcome = slot.poll_exit();
            if let Some(code) = outcome {
                // 退出码已经读到，容器本体可以回收。native 的 Child 由 Drop 处理。
                slot.cleanup_exited();
                if let Some(log) = &log {
                    let text = match code {
                        Some(code) => format!("exited code={code}"),
                        // 系统强杀拿不到退出码，不能写成 0 冒充正常退出。
                        None => "exited without an exit code".to_string(),
                    };
                    diag_log::write(log, "lifecycle", &text);
                }
                let snap = {
                    let mut guard = lock(&state);
                    guard.mark_exited_for(&id, ticket, code);
                    guard.get(&id).cloned()
                };
                emit_snapshot(&app, &id, snap.as_ref());
                break;
            }
            std::thread::sleep(POLL_INTERVAL);
        });
    }

    fn spawn_probe(
        &self,
        id: &str,
        ticket: u64,
        request: &StartRequest,
        slot: AliveSlot,
        log: Option<SharedLog>,
    ) {
        let state = self.lifecycle.clone();
        let app = self.app.clone();
        let id = id.to_string();
        let health_url = request.health_url.clone();
        let contract_url = request.contract_url.clone();
        let auth_token = request
            .container
            .as_ref()
            .and_then(|c| c.probe_token.clone());
        let role = request.role;
        let single = Duration::from_millis(request.timeout_ms.clamp(100, 3000));
        // 启动预算来自 roles 契约，不再用固定的 4 秒：Python 冷启动常常更久，
        // 提前判死会让用户看到「启动失败」，而服务几秒后其实就通了。
        let budget = Duration::from_millis(request.startup_budget_ms.clamp(1_000, 600_000));

        std::thread::spawn(move || {
            let started = Instant::now();
            let deadline = started + budget;
            let client = reqwest::blocking::Client::builder()
                .timeout(single)
                .build()
                .ok();
            // 进程已经退出就别再探到预算耗尽：启动即崩溃时白跑几十秒，
            // 还会在日志里留下一条误导性的「探测超时」。
            let alive = || slot.alive();

            // 先只等 health：没起来就探契约，每次都要白等一个请求超时。
            let health = match (&client, &health_url) {
                (Some(client), Some(url)) => probe_health(client, url, deadline, &alive),
                _ => ProbeState::Healthy,
            };
            let contract = match (&client, &contract_url) {
                (Some(client), Some(url)) if health == ProbeState::Healthy => {
                    probe_contract(client, url, role, deadline, &alive, auth_token.as_deref())
                }
                _ => health,
            };

            if !alive() {
                if let Some(log) = &log {
                    diag_log::write(
                        log,
                        "probe",
                        &format!(
                            "skipped: process already exited after={}ms",
                            started.elapsed().as_millis()
                        ),
                    );
                }
                return;
            }

            if let Some(log) = &log {
                diag_log::write(
                    log,
                    "probe",
                    &format!(
                        "health={health:?} contract={contract:?} after={}ms",
                        started.elapsed().as_millis()
                    ),
                );
            }

            let snap = {
                let mut guard = lock(&state);
                if health == ProbeState::Unhealthy {
                    // 进程可能还活着，只是没在预算内就绪：保留 pid，交给用户决定等待还是停止。
                    let reason = format!(
                        "启动超时：{} 秒内健康检查未通过，进程仍在运行，可稍后重试或先停止",
                        budget.as_secs()
                    );
                    let _ = guard.mark_probe_timeout(&id, ticket, &reason);
                } else if guard.mark_probe(&id, ticket, health, contract).is_ok() {
                    let _ = guard.mark_healthy(&id, ticket);
                }
                guard.get(&id).cloned()
            };
            emit_snapshot(&app, &id, snap.as_ref());
        });
    }
}

/// 把子进程输出按行泵进日志。管道关闭即线程结束，不另设停止信号。
fn spawn_pump(log: SharedLog, scope: &'static str, reader: impl Read + Send + 'static) {
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(reader);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            // 用字节读到换行再解码：子进程可能输出非 UTF-8，不能让解码失败终止日志。
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buffer);
                    diag_log::write(&log, scope, text.trim_end_matches(['\r', '\n']));
                }
                Err(_) => break,
            }
        }
    });
}

/// 发一个探测请求：显式要求对端在响应后关连接。
///
/// 不带这个头时，客户端拿到响应把连接丢进池子、池子随 Client 一起销毁，
/// 服务端收尾时就会吃到 RST（`WinError 10054`）。uvicorn 的 Proactor 事件
/// 循环会把这当成未捕获异常，把一整段栈打到自己控制台——外部启动的实例
/// 是用户自己在终端里跑起来的，那段栈直接刷在用户眼前，看起来像启动器把
/// 服务弄崩了。让服务端先收尾，谁也不必吃 RST。
fn probe_get(client: &reqwest::blocking::Client, url: &str) -> Option<reqwest::blocking::Response> {
    client
        .get(url)
        .header(reqwest::header::CONNECTION, "close")
        .send()
        .ok()
}

/// 读掉响应体再放手，最多 8 KiB。
///
/// 只要状态码就不要正文，等于在对方还在写的时候就关 socket，同样会触发
/// 上面那个 RST。health 端点返回几百字节，读干净的代价可以忽略。
fn drain_response(mut response: reqwest::blocking::Response) {
    let mut sink = Vec::new();
    let _ = response.by_ref().take(8 * 1024).read_to_end(&mut sink);
}

fn probe_health(
    client: &reqwest::blocking::Client,
    url: &str,
    deadline: Instant,
    alive: &dyn Fn() -> bool,
) -> ProbeState {
    let started = Instant::now();
    loop {
        if let Some(response) = probe_get(client, url) {
            let healthy = response.status().is_success();
            drain_response(response);
            if healthy {
                return ProbeState::Healthy;
            }
        }
        if !alive() || Instant::now() >= deadline {
            return ProbeState::Unhealthy;
        }
        std::thread::sleep(probe_gap(started.elapsed()));
    }
}

/// 探测间隔：前几秒抓得紧，之后放开。
///
/// 冷启动窗口里服务随时可能起来，50ms 一轮能少等；一分钟的预算若一直
/// 50ms 一轮就是一千多个请求，进程刚起来时反而在跟自己的 init 抢 CPU。
fn probe_gap(elapsed: Duration) -> Duration {
    if elapsed < Duration::from_secs(5) {
        POLL_INTERVAL
    } else {
        Duration::from_millis(400)
    }
}

fn probe_contract(
    client: &reqwest::blocking::Client,
    url: &str,
    role: Role,
    deadline: Instant,
    alive: &dyn Fn() -> bool,
    token: Option<&str>,
) -> ProbeState {
    let started = Instant::now();
    loop {
        // 这里要读 JSON，正文由 `json()` 读完，不再手工 drain。
        // input 的契约端点在无 token 时返回 401，容器模式由启动器注入 token。
        let request = client
            .get(url)
            .header(reqwest::header::CONNECTION, "close");
        let request = match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        };
        if let Some(response) = request.send().ok() {
            if response.status().is_success() {
                if let Ok(document) = response.json::<Value>() {
                    return match evaluate(role, &document) {
                        Compatibility::Compatible => ProbeState::Healthy,
                        Compatibility::Incompatible(_) => ProbeState::Unhealthy,
                    };
                }
            }
        }
        if !alive() || Instant::now() >= deadline {
            return ProbeState::Unhealthy;
        }
        std::thread::sleep(probe_gap(started.elapsed()));
    }
}
