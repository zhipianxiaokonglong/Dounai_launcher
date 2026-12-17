/**
 * 模块页：按 role 分组的卡片，实例是卡片里的行。
 *
 * 为什么卡片承载模块、而不是「一行一个实例」：M2 之后同一模块可以有多个实例
 * （stable / local / 第三方变体），并排放在一起才看得出「它们抢的是同一个槽」。
 */

import {
  isDesktop,
  removeLocalModule,
  restartInstance,
  setInstanceEngine,
  setModuleEnabled,
  startModule,
  stopModule,
  switchActive,
  uninstallModule,
  confirmLocalSource,
  prepareInstanceEnv,
  type InstanceRuntimeView,
  type InstanceUsage,
} from "../../bridge.js";
import {
  bindActions,
  clear,
  confirmModal,
  esc,
  openModal,
  toast,
} from "../dom.js";
import { startEverything, stopEverything } from "../bulk.js";
import { icon, roleIcon } from "../icons.js";
import {
  beginEnvJob,
  describeError,
  endEnvJob,
  envJobOf,
  formatBytes,
  formatPercent,
  hasLiveProcess,
  isExternal,
  isRunning,
  moduleName,
  refreshViews,
  runCounts,
  store,
  usageOf,
  type EnvJob,
} from "../store.js";
import {
  ROLE_DESC,
  ROLE_HINT,
  ROLE_ORDER,
  ROLE_TAG,
  layerOf,
  layerTitle,
  type Layer,
} from "../roles.js";


/** 渲染上下文：页头与正文容器由外壳传入。 */
export interface ViewSlots {
  head: HTMLElement;
  body: HTMLElement;
}

/** 模块页的筛选条件（重绘时保留）。 */
const filter = {
  query: "",
  onlyProblems: false,
};

export function renderModules(slots: ViewSlots): void {
  renderHead(slots.head);
  renderBody(slots.body);
}

/* ------------------------------------------------------------------ */
/* 页头                                                                */
/* ------------------------------------------------------------------ */

function renderHead(head: HTMLElement): void {
  const counts = runCounts();
  const problems = counts.failed;
  const bits = [`${counts.running} / ${counts.total} 运行中`];
  if (counts.starting > 0) bits.push(`${counts.starting} 启动中`);
  if (problems > 0) bits.push(`${problems} 需处理`);
  if (counts.external > 0) bits.push(`${counts.external} 外部启动`);

  head.innerHTML = `
    <div>
      <h1>模块</h1>
      <div class="sub">${esc(bits.join(" · "))}</div>
    </div>
    <div class="sp">
      <button class="btn btn--sm" type="button" data-act="catalog">下载中心</button>
      <button class="btn btn--sm" type="button" data-act="stop-all">停止全部</button>
      <button class="btn btn--primary btn--sm" type="button" data-act="start-all" title="启动隐式默认链路，逐步骤结果见「链路」页">一键启动</button>
    </div>
  `;

  bindActions(head, [
    { act: "catalog", run: () => goToDownload() },
    { act: "start-all", run: () => startEverythingAndRepaint() },
    { act: "stop-all", run: () => stopEverythingAndRepaint() },
  ]);
}

/* ------------------------------------------------------------------ */
/* 正文                                                                */
/* ------------------------------------------------------------------ */

function renderBody(body: HTMLElement): void {
  const scrollTop = body.scrollTop;
  clear(body);
  body.classList.remove("pbody--flush");

  if (!isDesktop()) {
    body.innerHTML = `
      <div class="placeholder">
        <span class="ph-ico">${icon("modules", 18)}</span>
        <b>浏览器模式只能预览界面</b>
        <p>实例状态、启停与安装都需要桌面端。请用 <code>npm run tauri dev</code> 或安装包打开。</p>
      </div>
    `;
    return;
  }

  body.appendChild(buildToolbar());

  const visible = filteredViews();
  const grouped = new Map<Layer, Map<string, InstanceRuntimeView[]>>();
  for (const view of visible) {
    const layer = layerOf(view.instance.role, view.instance.module_id);
    const byModule = grouped.get(layer) ?? new Map<string, InstanceRuntimeView[]>();
    const list = byModule.get(view.instance.module_id) ?? [];
    list.push(view);
    byModule.set(view.instance.module_id, list);
    grouped.set(layer, byModule);
  }

  if (grouped.size === 0) {
    body.insertAdjacentHTML(
      "beforeend",
      `<div class="placeholder">
        <span class="ph-ico">${icon("modules", 18)}</span>
        <b>${store.views.length === 0 ? "还没有登记任何模块" : "没有匹配的实例"}</b>
        <p>${
          store.views.length === 0
            ? "到「下载」页从已信任的源装一个签名包，或到「导入本地」装一个 .zip 离线包。登记源码目录不会复制也不会删除你的文件。"
            : "清空搜索词或取消「只看有问题的」再试。"
        }</p>
        ${
          store.views.length === 0
            ? `<div class="sp" style="gap:8px">
                 <button class="btn btn--primary btn--sm" type="button" data-act="catalog">打开下载中心</button>
                 <button class="btn btn--sm" type="button" data-act="goto-import">导入本地包</button>
               </div>`
            : ""
        }
      </div>`,
    );
  }

  for (const role of ROLE_ORDER) {
    const byModule = grouped.get(role);
    if (!byModule || byModule.size === 0) continue;

    const views = [...byModule.values()].flat();
    const running = views.filter((view) => isRunning(view)).length;
    const activeInstance = views.length > 1 ? views.find((view) => view.active) : undefined;
    // 单实例时不再写当前实例：实例行上的单选态已经说明了，页头再写一遍
    // 会把分组行挤到换行或截断。多实例时点名 instance_id，变体一眼可辨。
    const statParts = [`${running}/${views.length} 运行`];
    if (activeInstance) statParts.push(`当前实例 = ${activeInstance.instance.instance_id}`);

    const group = document.createElement("section");
    const title = layerTitle(role);
    group.innerHTML = `
      <div class="mgrp">
        <span class="role" data-role="${esc(role)}"><i></i>${esc(ROLE_TAG[role])}</span>
        <h3>${esc(title)}</h3>
        <span class="desc">${esc(ROLE_HINT[role])}</span>
        <span class="line"></span>
        <span class="stat">${esc(statParts.join(" · "))}</span>
      </div>
      <div class="mcards"></div>
    `;
    const cards = group.querySelector(".mcards");
    if (cards) {
      for (const [moduleId, list] of byModule) {
        cards.appendChild(buildCard(moduleId, list));
      }
    }
    body.appendChild(group);
  }

  bindBodyActions(body);
  body.scrollTop = scrollTop;
}

function buildToolbar(): HTMLElement {
  const bar = document.createElement("div");
  bar.className = "toolbar";
  bar.innerHTML = `
    <input id="module-search" class="input grow" type="search" placeholder="搜索模块或实例…" value="${esc(filter.query)}" />
    <label class="check">
      <input id="module-problems" type="checkbox" ${filter.onlyProblems ? "checked" : ""} />
      只看有问题的
    </label>
  `;
  bar.querySelector<HTMLInputElement>("#module-search")?.addEventListener("input", (event) => {
    filter.query = (event.target as HTMLInputElement).value.trim().toLowerCase();
    const body = document.getElementById("pbody");
    if (body) renderBody(body);
  });
  bar
    .querySelector<HTMLInputElement>("#module-problems")
    ?.addEventListener("change", (event) => {
      filter.onlyProblems = (event.target as HTMLInputElement).checked;
      const body = document.getElementById("pbody");
      if (body) renderBody(body);
    });
  return bar;
}

function filteredViews(): InstanceRuntimeView[] {
  const q = filter.query;
  return store.views.filter((view) => {
    if (q) {
      const haystack =
        `${view.instance.module_id} ${view.instance.instance_id} ${moduleName(view.instance.module_id)}`.toLowerCase();
      if (!haystack.includes(q)) return false;
    }
    if (filter.onlyProblems) {
      const phase = view.snapshot?.phase ?? "stopped";
      const unverified = view.instance.source_kind === "dir" || view.instance.verdict !== "A";
      if (phase !== "failed" && !unverified) return false;
    }
    return true;
  });
}

/* ------------------------------------------------------------------ */
/* 卡片                                                                */
/* ------------------------------------------------------------------ */

function buildCard(moduleId: string, views: InstanceRuntimeView[]): HTMLElement {
  const card = document.createElement("article");
  card.className = "mcard";

  const role: Layer = views[0]
    ? layerOf(views[0].instance.role, views[0].instance.module_id)
    : "auxiliary";
  card.dataset.role = role;
  card.style.setProperty("--role", `var(--role-${roleKey(role)})`);
  card.style.setProperty("--role-soft", `var(--role-${roleKey(role)}-soft)`);

  const hasDir = views.some((view) => view.instance.source_kind === "dir");
  const unverified = hasDir || views.some((view) => view.instance.verdict !== "A");
  if (unverified) card.classList.add("mcard--warn");

  const counter = views.find((view) => view.active) ?? views[0];

  const meta: string[] = [
    `<span title="${esc(moduleId)}">${esc(moduleId)}</span>`,
    `<em>·</em><span>v${esc(counter?.instance.version ?? "—")}</span>`,
    `<em>·</em><span>${esc(views[0]?.instance.source_kind ?? "zip")}</span>`,
  ];
  if (hasDir) meta.push('<span class="warn">本地源码 · 未验证</span>');
  else if (unverified) meta.push('<span class="warn">未验证</span>');

  const desc = viewDescription(views[0], role);
  const facts = moduleFacts(views);

  card.innerHTML = `
    <div class="mcard-left">
      <div class="mcard-main">
        <span class="mcard-ico" aria-hidden="true">${roleIcon(role, 17)}</span>
        <div class="mcard-title">
          <div class="mcard-name">
            <b title="${esc(moduleName(moduleId))}">${esc(moduleName(moduleId))}</b>
            ${moduleStatusChip(views)}
          </div>
          <p class="mcard-desc">${esc(desc)}</p>
          <div class="mcard-meta">${meta.join("")}</div>
          ${facts.length > 0 ? `<div class="mcard-facts">${facts.map((fact) => `<span>${esc(fact)}</span>`).join("<em>·</em>")}</div>` : ""}
        </div>
      </div>
      <div class="mcard-acts"></div>
    </div>
    <div class="mcard-insts"></div>
  `;

  const list = card.querySelector(".mcard-insts");
  if (list) {
    for (const view of views) list.appendChild(buildInstanceBlock(view));
  }

  const foot = card.querySelector(".mcard-acts");
  if (foot) foot.innerHTML = cardFootHtml(moduleId, views);

  return card;
}

/**
 * 卡片左栏的事实条：安装时长、判级、依赖状态。
 *
 * 三项都取自实例本身，不另算一份。取 active 那个实例与版本号、来源同一口径——
 * 同一模块的两个实例安装时间可能不同，混着显示会自相矛盾。
 */
function moduleFacts(views: InstanceRuntimeView[]): string[] {
  const counter = views.find((view) => view.active) ?? views[0];
  if (!counter) return [];
  const facts: string[] = [];
  const ago = installedAgo(counter.instance.installed_at);
  if (ago) facts.push(ago);
  facts.push(`判级 ${counter.instance.verdict}`);
  // shell 不跑 Python，说「依赖已就绪」会让人以为它也会装 venv。
  if (counter.instance.role === "shell") facts.push("不需要运行时");
  else facts.push(counter.prepared ? "依赖已就绪" : "依赖未装");
  return facts;
}

/** 「已装 3 天」这类相对时间；装到今天则精确到小时。 */
function installedAgo(installedAt: string): string {
  const at = Date.parse(installedAt);
  if (Number.isNaN(at)) return "";
  const elapsed = Math.max(0, Date.now() - at);
  const hours = Math.floor(elapsed / 3_600_000);
  if (hours < 1) return "刚装上";
  if (hours < 24) return `已装 ${hours} 小时`;
  return `已装 ${Math.floor(hours / 24)} 天`;
}

/** CSS 里的角色令牌后缀：auxiliary / dexkit 的变量名更短。 */
function roleKey(role: Layer): string {
  if (role === "auxiliary") return "aux";
  if (role === "dexkit") return "dex";
  return role;
}

/** 卡片级状态：优先级 running > starting > failed > stopped。 */
function moduleStatusChip(views: InstanceRuntimeView[]): string {
  const phases = views.map((view) => view.snapshot?.phase ?? "stopped");
  const external = views.some((view) => isExternal(view));
  const running = phases.filter((p) => p === "running").length;
  if (running > 0) {
    const extra = external ? " · 含外部" : "";
    return `<span class="chip chip--run"><i class="dot dot--run"></i>运行中${extra}</span>`;
  }
  if (phases.includes("starting")) {
    return '<span class="chip chip--warn"><i class="dot dot--warn"></i>启动中</span>';
  }
  const failedView = views.find((view) => view.snapshot?.phase === "failed");
  if (failedView) {
    // 进程还在，只是没在启动预算内就绪：不是崩溃，别写成「启动失败」。
    if (hasLiveProcess(failedView)) {
      return '<span class="chip chip--warn"><i class="dot dot--warn"></i>启动超时</span>';
    }
    const code = failedView.snapshot?.exit_code;
    const label = code === null || code === undefined ? "启动失败" : `异常退出 ${code}`;
    return `<span class="chip chip--fail"><i class="dot dot--fail"></i>${esc(label)}</span>`;
  }
  return '<span class="chip chip--stop">○ 未运行</span>';
}

/** 单个实例自己的状态：同一模块的两个实例可以一个跑一个停。 */
function instancePhaseChip(view: InstanceRuntimeView): string {
  const phase = view.snapshot?.phase ?? "stopped";
  if (phase === "running") {
    return isExternal(view)
      ? '<span class="chip chip--warn"><i class="dot dot--warn"></i>外部运行</span>'
      : '<span class="chip chip--run"><i class="dot dot--run"></i>运行中</span>';
  }
  if (phase === "starting") return '<span class="chip chip--warn"><i class="dot dot--warn"></i>启动中</span>';
  if (phase === "failed") {
    if (hasLiveProcess(view)) return '<span class="chip chip--warn">启动超时</span>';
    const code = view.snapshot?.exit_code;
    const label = code === null || code === undefined ? "启动失败" : `异常退出 ${code}`;
    return `<span class="chip chip--fail"><i class="dot dot--fail"></i>${esc(label)}</span>`;
  }
  return '<span class="chip chip--stop">未运行</span>';
}

function viewDescription(view: InstanceRuntimeView | undefined, role: Layer): string {
  if (!view) return ROLE_DESC[role];
  if (view.instance.note) return view.instance.note;
  return ROLE_DESC[role];
}

function buildInstanceBlock(view: InstanceRuntimeView): HTMLElement {
  const block = document.createElement("div");
  const external = isExternal(view);
  block.className = external ? "mi mi--warn" : "mi";

  const dotClass = phaseDot(view);
  const chips: string[] = [];
  // 「当前实例」用单选语义表达，不只是一个静态徽标：一行就是一组里的一个选项。
  // 外部实例由别的进程提供服务，切 active 会被后端拒绝，这里直接不给控件。
  if (!isExternal(view) && view.instance.role !== "auxiliary") {
    chips.push(
      view.active
        ? `<button type="button" class="chip chip--active active-pick active-pick--on" aria-pressed="true" data-act="switch-active" data-id="${esc(view.instance.instance_id)}" title="这是当前实例：占用规范端口，默认链路和一键启动都用它。点一下可重新确认。" aria-label="当前实例 ${esc(view.instance.instance_id)}">当前实例</button>`
        : `<button type="button" class="chip chip--pick active-pick" aria-pressed="false" data-act="switch-active" data-id="${esc(view.instance.instance_id)}" title="设为当前实例：会停掉当前实例、启动它，并验证健康与契约；失败自动回滚" aria-label="设为当前实例 ${esc(view.instance.instance_id)}">设为当前</button>`,
    );
  } else if (view.active) {
    // 外部/辅助实例也可能是 active，但没有切换控件，保留只读标签说明状态。
    chips.push('<span class="chip chip--active">当前实例</span>');
  }
  if (view.engine === "docker") {
    chips.push('<span class="chip chip--docker" title="这个实例用本机 Docker 容器运行">容器</span>');
  }
  if (external) chips.push('<span class="chip chip--warn">外部启动</span>');
  else if (view.instance.source_kind === "dir") chips.push('<span class="chip chip--warn">未验证</span>');
  if (view.disabled) chips.push('<span class="chip chip--stop">已停用</span>');
  if (!view.prepared && !isRunning(view)) {
    chips.push(
      view.engine === "docker"
        ? '<span class="chip chip--warn">镜像未构建</span>'
        : '<span class="chip chip--warn">依赖未装</span>',
    );
  }
  // 包内没声明 snapshot_sha256 时，这份快照是运行时算出来的，不是发布者的承诺。
  // 不是错误，但要让人知道「换成重装能恢复锚定」这条线索存在。
  if (view.prepared && view.env_pinned === false && view.instance.source_kind === "zip") {
    chips.push(
      '<span class="chip chip--warn" title="这个包的 manifest 没有声明依赖快照哈希，本次哈希由本地解析得出">快照未锚定</span>',
    );
  }

  const health = healthChip(view);
  const detail = instanceDetailText(view);
  const port = view.port === null ? "无端口" : `:${view.port}`;

  block.innerHTML = `
    <div class="mi-head">
      ${instancePhaseChip(view)}
      <span class="sp"></span>
      <span class="mi-meta">${esc(port)}</span>
    </div>
    <div class="mi-line">
      <span class="dot ${dotClass}"></span>
      <span class="mi-name" title="${esc(view.instance.instance_id)}">${esc(view.instance.instance_id)}</span>
      ${chips.join("")}
    </div>
    ${usageRow(view)}
    <div class="mi-line">
      ${health}
      ${detail ? `<span class="mi-meta">${esc(detail)}</span>` : ""}
      <span class="sp"></span>
      ${instanceButtons(view)}
      ${instanceMenuHtml(view)}
    </div>
    <div class="env-slot" data-env-job="${esc(view.instance.instance_id)}"></div>
  `;
  paintEnvJob(block, view.instance.instance_id);
  return block;
}

/**
 * 实例的资源占用行。
 *
 * 节点始终存在，没有读数时带 `hidden`：结构随读数出现/消失而变，patch 就得
 * 重建 DOM，滚动位置与按钮焦点都会丢。
 */
function usageRow(view: InstanceRuntimeView): string {
  const usage = usageOf(view.instance.instance_id);
  const live = Boolean(usage && usage.working_set_bytes !== null);
  const body = usage ? usageInner(usage) : "";
  return `<div class="mi-usage" data-usage="${esc(view.instance.instance_id)}"${live ? "" : " hidden"}>${body}</div>`;
}

function usageInner(usage: InstanceUsage): string {
  return `
    <span>mem <b>${esc(formatBytes(usage.working_set_bytes))}</b></span>
    <em>·</em>
    <span>cpu <b>${esc(formatPercent(usage.cpu_percent))}</b></span>
    <em>·</em>
    <span><b>${usage.process_count ?? "—"}</b> proc</span>
  `;
}

/** 采样推送到达时只改占用行，不重绘卡片。 */
export function patchModuleUsage(): void {
  for (const node of Array.from(document.querySelectorAll<HTMLElement>("[data-usage]"))) {
    const id = node.dataset.usage;
    if (!id) continue;
    const usage = usageOf(id);
    const live = Boolean(usage && usage.working_set_bytes !== null);
    node.hidden = !live;
    if (!live || !usage) {
      node.innerHTML = "";
      continue;
    }
    node.innerHTML = usageInner(usage);
  }
}

/* ------------------------------------------------------------------ */
/* 依赖安装进度                                                        */
/* ------------------------------------------------------------------ */

/** 引擎阶段的序号与总数，只用于把「同步依赖」这类文案变成 4/6。 */
const PHASE_STEP: Record<string, number> = {
  uv: 1,
  python: 2,
  resolve: 3,
  sync: 4,
  verify: 5,
  done: 6,
};
const PHASE_TOTAL = 6;

/**
 * 一行进度。失败后保留原因，成功后整行消失。
 *
 * 为什么不做百分比进度条：uv 不提供「已装 N 个」的稳定接口，按行猜出来的数字
 * 会是假的。这里只按阶段推进，细节交给后端报上来的包名。
 */
function envJobHtml(job: EnvJob): string {
  if (job.error) {
    return `
      <div class="env-job env-job--fail" title="${esc(job.error)}">
        <span class="env-job-title">安装依赖失败</span>
        <span class="env-job-detail">${esc(job.error)}</span>
      </div>`;
  }
  const step = job.phase === "starting" ? 0 : PHASE_STEP[job.phase] ?? 0;
  const elapsed = Math.max(0, Math.round((Date.now() - job.startedAt) / 1000));
  const counter = step > 0 ? `${step}/${PHASE_TOTAL} ` : "";
  const detail = job.detail
    ? `<span class="env-job-detail" title="${esc(job.detail)}">${esc(job.detail)}</span>`
    : "";
  const width = Math.round((step / PHASE_TOTAL) * 100);
  return `
    <div class="env-job">
      <span class="env-job-spin" aria-hidden="true"></span>
      <span class="env-job-title">安装依赖 · ${counter}${esc(job.title)}</span>
      <span class="env-job-time">${elapsed}s</span>
      ${detail}
      <span class="env-job-bar" aria-hidden="true"><i style="width:${width}%"></i></span>
    </div>`;
}

function paintEnvJob(root: ParentNode, instanceId: string): void {
  const slot = Array.from(root.querySelectorAll<HTMLElement>("[data-env-job]")).find(
    (node) => node.dataset.envJob === instanceId,
  );
  if (!slot) return;
  const job = envJobOf(instanceId);
  slot.innerHTML = job ? envJobHtml(job) : "";
}

/** 后端推来一条进度：只改这一行，不重绘整页。 */
export function patchEnvJob(instanceId: string): void {
  const slots = Array.from(document.querySelectorAll<HTMLElement>("[data-env-job]")).filter(
    (node) => node.dataset.envJob === instanceId,
  );
  if (slots.length === 0) return;
  const job = envJobOf(instanceId);
  const html = job ? envJobHtml(job) : "";
  for (const node of slots) node.innerHTML = html;
}

function phaseDot(view: InstanceRuntimeView): string {
  const phase = view.snapshot?.phase ?? "stopped";
  if (phase === "running") return "dot--run";
  if (phase === "starting" || phase === "stopping") return "dot--warn";
  if (phase === "failed") return "dot--fail";
  return "dot--idle";
}

function healthChip(view: InstanceRuntimeView): string {
  const health = view.snapshot?.health ?? "not_checked";
  if (health === "healthy") return '<span class="chip chip--run">health ok</span>';
  if (health === "unhealthy") return '<span class="chip chip--fail">health 失败</span>';
  if (health === "pending") return '<span class="chip chip--warn">health 待定</span>';
  return '<span class="chip chip--stop">未探测</span>';
}

/** 端口已经单独占一行，这里只补进程号与判级。 */
function instanceDetailText(view: InstanceRuntimeView): string {
  const parts: string[] = [];
  if (view.snapshot?.pid) parts.push(`pid ${view.snapshot.pid}`);
  if (view.instance.verdict !== "A") parts.push(`判级 ${view.instance.verdict}`);
  return parts.join(" · ");
}

function instanceButtons(view: InstanceRuntimeView): string {
  const id = esc(view.instance.instance_id);
  const running = isRunning(view) || hasLiveProcess(view);
  if (isExternal(view)) {
    return `<button class="btn btn--sm" type="button" data-act="detail" data-id="${id}">详情</button>`;
  }
  if (running) {
    return `<button class="btn btn--sm" type="button" data-act="stop" data-id="${id}">停止</button>`;
  }
  const disabledAttr = view.disabled ? " disabled title=\"模块已停用，先启用\"" : "";
  // 依赖没装就启动只会失败，还容易让人以为模块坏了。先给装依赖这一步。
  if (!view.prepared) {
    const docker = view.engine === "docker";
    const label = docker ? "构建镜像" : "安装依赖";
    const hint = docker
      ? "先在本机 Docker 上构建这个模块的镜像，再启动容器"
      : "这个模块要先装依赖才能启动";
    return `<button class="btn btn--sm btn--primary" type="button" data-act="prepare" data-id="${id}"${disabledAttr} title="${hint}">${label}</button>`;
  }
  return `<button class="btn btn--sm btn--primary" type="button" data-act="start" data-id="${id}"${disabledAttr}>启动</button>`;
}

/**
 * 实例行自己的动作菜单：详情、日志、重启、依赖、卸载都作用在这一行，
 * 不再像过去那样绑定到卡片里「第一个非外部实例」这个隐含的主实例上。
 * 外部实例由别的进程提供服务，重启/卸载/装依赖都做不到，只给详情与日志。
 */
function instanceMenuHtml(view: InstanceRuntimeView): string {
  const id = esc(view.instance.instance_id);
  const items: string[] = [
    `<button type="button" data-act="detail" data-id="${id}">实例详情</button>`,
    `<button type="button" data-act="logs" data-id="${id}">查看日志</button>`,
  ];
  if (!isExternal(view)) {
    items.push(`<button type="button" data-act="restart" data-id="${id}">重启</button>`);
    if (view.instance.role !== "shell") {
      if (view.engine === "docker") {
        items.push(`<button type="button" data-act="prepare" data-id="${id}">重新构建镜像</button>`);
      } else {
        items.push(
          `<button type="button" data-act="prepare" data-id="${id}">安装依赖</button>`,
          `<button type="button" data-act="prepare-offline" data-id="${id}">安装依赖（离线）</button>`,
        );
      }
    }
    // 引擎切换只在 manifest 声明了 container 时出现。docker 不可用时禁用并说明原因。
    if (view.container_supported) {
      const target = view.engine === "docker" ? "native" : "docker";
      const label = view.engine === "docker" ? "改用本机进程" : "改用 Docker 容器";
      const blocked = target === "docker" && !view.docker_available;
      const hint = blocked
        ? "未检测到可用的 Docker 引擎。请先安装并启动 Docker Desktop"
        : target === "docker"
          ? "停掉当前进程后切换；切换前要先构建镜像"
          : "停掉当前容器后切回本机进程运行";
      items.push(
        `<button type="button" data-act="switch-engine" data-id="${id}" data-engine="${target}"${blocked ? " disabled" : ""} title="${hint}">${label}</button>`,
      );
    }
    if (view.instance.source_kind === "dir") {
      items.push(`<button type="button" data-act="unlink" data-id="${esc(view.instance.module_id)}">解除登记</button>`);
    } else {
      items.push(
        `<button class="danger" type="button" data-act="uninstall" data-id="${id}">卸载…</button>`,
      );
    }
  }
  return `
    <details class="menu" aria-label="更多操作">
      <summary class="btn btn--quiet btn--sm" aria-label="更多动作">⋯</summary>
      <div class="menu-body">${items.join("")}</div>
    </details>
  `;
}

/** 卡片底栏：只放模块级动作，实例级动作都在各自实例行上。 */
function cardFootHtml(moduleId: string, views: InstanceRuntimeView[]): string {
  const id = esc(moduleId);
  const adminUi = views.find((view) => !isExternal(view))?.admin_ui ?? views[0]?.admin_ui ?? null;
  const canManage = views.some((view) => isRunning(view));
  // 声明了 requires_running 的界面，实例没跑起来时不给按钮——
  // 点了只会打开一个连不上的页面。
  const adminReady = adminUi !== null && (!adminUi.requires_running || canManage);
  const dirInstance = views.find((view) => view.instance.source_kind === "dir");
  // 目录源码以 HEAD 为信任锚：没有确认过，或确认后 HEAD 又变了，都必须重新确认。
  // 后端会硬拒未确认的目录实例；这里必须同步给出按钮，否则用户只能看到「启动失败」。
  const confirmedHead = dirInstance?.instance.head_confirmed;
  const currentHead = dirInstance?.instance.git?.head;
  const needsConfirm = Boolean(
    dirInstance && (!confirmedHead || (currentHead && confirmedHead !== currentHead)),
  );
  const disabled = views[0]?.disabled ?? false;

  const parts: string[] = [];
  if (needsConfirm && dirInstance) {
    parts.push(
      `<button class="btn btn--sm btn--primary" type="button" data-act="confirm-source" data-id="${esc(dirInstance.instance.instance_id)}">确认变更并启动</button>`,
    );
  }
  // 管理页按 module_id 路由，是模块级入口，留在底栏。
  if (adminUi) {
    const label = esc(adminUi.label);
    parts.push(
      adminReady
        ? `<button class="btn btn--sm" type="button" data-act="admin" data-id="${id}" title="打开${label}">设置</button>`
        : `<button class="btn btn--sm" type="button" data-act="admin" data-id="${id}" disabled title="实例启动后可打开${label}">设置</button>`,
    );
  }
  parts.push(
    `<button class="btn btn--sm" type="button" data-act="toggle" data-id="${id}">${disabled ? "启用模块" : "停用模块"}</button>`,
  );

  return parts.join("");
}

const boundBodies = new WeakSet<HTMLElement>();

function bindBodyActions(body: HTMLElement): void {
  // 动作表每次重绘都要刷新：body 跨视图复用，别的视图 bindActions 会覆盖同一张表。
  // bindActions 对同一 root 幂等（click 监听只挂一次，表 clear 后重填），可安全重复调用。
  bindActions(body, [
    { act: "start", run: (node) => startOne(node.dataset.id ?? "") },
    { act: "stop", run: (node) => stopOne(node.dataset.id ?? "") },
    { act: "restart", run: (node) => restartOne(node.dataset.id ?? "") },
    { act: "detail", run: (node) => showInstanceDetail(node.dataset.id ?? "") },
    { act: "logs", run: (node) => openLogsFor(node.dataset.id ?? "") },
    { act: "switch-active", run: (node) => makeActive(node.dataset.id ?? "") },
    { act: "confirm-source", run: (node) => confirmSource(node.dataset.id ?? "") },
    { act: "prepare", run: (node) => prepareEnv(node.dataset.id ?? "", true) },
    { act: "prepare-offline", run: (node) => prepareEnv(node.dataset.id ?? "", false) },
    {
      act: "switch-engine",
      run: (node) => switchEngine(node.dataset.id ?? "", node.dataset.engine === "docker" ? "docker" : "native"),
    },
    { act: "admin", run: (node) => openAdmin(node.dataset.id ?? "") },
    { act: "toggle", run: (node) => toggleModule(node.dataset.id ?? "") },
    { act: "uninstall", run: (node) => askUninstall(node.dataset.id ?? "") },
    { act: "unlink", run: (node) => askUnlink(node.dataset.id ?? "") },
    { act: "catalog", run: () => goToDownload() },
    {
      act: "goto-import",
      run: () => {
        window.dispatchEvent(new CustomEvent("dounai:navigate", { detail: "import" }));
      },
    },
  ]);

  // 下面这些是额外的委托监听（点空白收起、滚动收起、菜单翻转），
  // 与动作表无关。body 跨重绘复用，这几条只挂一次，避免累积。
  if (boundBodies.has(body)) return;
  boundBodies.add(body);

  // 点空白处收起所有菜单
  body.addEventListener("click", (event) => {
    const target = event.target as HTMLElement | null;
    if (target?.closest(".menu")) return;
    closeAllMenus(body);
  });

  // 列表滚动后原先算出来的上下方向就失效了，直接收起
  body.addEventListener(
    "scroll",
    () => {
      closeAllMenus(body);
    },
    { passive: true },
  );

  // details 的 toggle 不冒泡，只能捕获。菜单默认向上展开，上方空间不够时
  // 改成向下，否则整块浮层会落在滚动容器上沿之外；同时把所在卡片抬层，
  // 免得浮层被后一张卡的背景盖住。
  body.addEventListener(
    "toggle",
    (event) => {
      const menu = event.target as HTMLDetailsElement | null;
      if (!menu?.classList.contains("menu")) return;
      if (menu.open) {
        // 同时只留一个展开：否则相邻卡片的浮层会互相叠住
        body.querySelectorAll<HTMLDetailsElement>(".menu[open]").forEach((other) => {
          if (other !== menu) other.open = false;
        });
      }
      const card = menu.closest(".mcard");
      card?.classList.toggle("mcard--menu-open", menu.open);
      const panel = menu.querySelector<HTMLElement>(".menu-body");
      if (!menu.open) {
        menu.removeAttribute("data-dir");
        if (panel) panel.style.maxHeight = "";
        return;
      }
      const summary = menu.querySelector("summary");
      if (!summary || !panel) return;
      // 可用空间要按真正裁剪浮层的滚动容器算，不是按视口：列表整体在
      // .pbody 里，卡片贴顶时上方空间看着有几百像素，实际全是容器外。
      const clip = clipRect(menu);
      const sr = summary.getBoundingClientRect();
      const above = sr.top - clip.top - 8;
      const below = clip.bottom - sr.bottom - 8;
      const needed = panel.getBoundingClientRect().height;
      const dir = above >= needed || above >= below ? "up" : "down";
      menu.dataset.dir = dir;
      // 两侧都放不下时收窄面板自身高度，让菜单项内部滚动而不是越出容器
      const room = Math.max(120, Math.floor(dir === "up" ? above : below));
      panel.style.maxHeight = room < needed ? `${room}px` : "";
    },
    true,
  );
}

function closeAllMenus(scope: HTMLElement): void {
  scope.querySelectorAll<HTMLDetailsElement>(".menu[open]").forEach((menu) => {
    menu.open = false;
  });
}

/**
 * 找到会裁剪浮层的最近滚动容器。没有滚动祖先时退回视口。
 */
function clipRect(node: HTMLElement): { top: number; bottom: number } {
  for (let el = node.parentElement; el; el = el.parentElement) {
    const style = getComputedStyle(el);
    if (style.overflowY !== "visible" || style.overflowX !== "visible") {
      const rect = el.getBoundingClientRect();
      return { top: rect.top, bottom: rect.bottom };
    }
  }
  return { top: 0, bottom: window.innerHeight };
}

/**
 * 同一实例的操作正在进行时，忽略重复点击。
 *
 * 委托监听已经幂等，但按钮在异步返回前仍然可点：双击、或用户看到没反应
 * 再点一次，都会发出第二个请求，后端只会回「实例已在启动中」。
 */
const inFlight = new Set<string>();

async function startOne(instanceId: string): Promise<void> {
  if (!instanceId) return;
  if (inFlight.has(`start:${instanceId}`)) {
    toast(`${instanceId} 正在启动中，请稍候…`);
    return;
  }
  inFlight.add(`start:${instanceId}`);
  try {
    const view = store.views.find((item) => item.instance.instance_id === instanceId);
    // 依赖没装就点启动：先把这一步补上，而不是让后端报「环境未就绪」。
    if (view && !view.prepared) {
      toast(`${instanceId} 还没装依赖，先装依赖…`);
      const ready = await prepareEnv(instanceId, true);
      if (!ready) return;
    }
    toast(`正在启动 ${instanceId}…`);
    const result = await startModule(instanceId);
    if (result.run === "failed") {
      const reason = result.last_error ?? "未知原因";
      // 目录源码的 HEAD 变了会被后端硬拒。此时不能只弹一句失败，
      // 必须把用户带到「确认源码现状」——否则界面上没有任何恢复入口。
      if (/HEAD.*(变化|变更)|重新确认|已确认.*当前/.test(reason)) {
        toast("本地源码已变化，需要重新确认后启动", "error");
        await confirmSource(instanceId);
        return;
      }
      toast(`启动失败：${reason}`, "error");
    } else if (result.external) {
      toast(`${instanceId} 已在外部运行，本次没有重启`, "ok");
    } else {
      const pid = result.pid ? `（pid ${result.pid}）` : "";
      toast(`已启动 ${instanceId}${pid}`, "ok");
    }
  } catch (error) {
    const reason = describeError(error);
    if (/HEAD.*(变化|变更)|重新确认|已确认.*当前/.test(reason)) {
      toast("本地源码已变化，需要重新确认后启动", "error");
      await confirmSource(instanceId);
      return;
    }
    toast(`启动失败：${reason}`, "error");
  } finally {
    inFlight.delete(`start:${instanceId}`);
  }
  await refreshModules();
}

async function stopOne(instanceId: string): Promise<void> {
  if (!instanceId) return;
  if (inFlight.has(`stop:${instanceId}`)) return;
  inFlight.add(`stop:${instanceId}`);
  try {
    await stopModule(instanceId);
    toast(`已停止 ${instanceId}`, "ok");
  } catch (error) {
    toast(`停止失败：${describeError(error)}`, "error");
  } finally {
    inFlight.delete(`stop:${instanceId}`);
  }
  await refreshModules();
}

async function restartOne(instanceId: string): Promise<void> {
  if (!instanceId) return;
  if (inFlight.has(`restart:${instanceId}`)) return;
  inFlight.add(`restart:${instanceId}`);
  try {
    toast(`正在重启 ${instanceId}…`);
    const view = await restartInstance(instanceId);
    if (view.run === "failed") {
      toast(`重启失败：${view.last_error ?? "未知原因"}`, "error");
    } else {
      toast(`已重启 ${instanceId}`, "ok");
    }
  } catch (error) {
    toast(`重启失败：${describeError(error)}`, "error");
  } finally {
    inFlight.delete(`restart:${instanceId}`);
  }
  await refreshModules();
}

async function startEverythingAndRepaint(): Promise<void> {
  await startEverything();
  await refreshModules();
}

async function stopEverythingAndRepaint(): Promise<void> {
  await stopEverything();
  await refreshModules();
}

async function makeActive(instanceId: string): Promise<void> {
  const view = store.views.find((item) => item.instance.instance_id === instanceId);
  if (view?.active) {
    toast(`${instanceId} 已经是当前实例`, "ok");
    return;
  }
  confirmModal({
    title: "设为当前实例？",
    subtitle: instanceId,
    confirmLabel: "切换",
    bodyHtml: `
      <div class="alert">
        <b>会停掉当前实例，再启动它</b>
        切换会停掉本角色当前的实例，启动这个实例，并通过健康与契约探测。
        任何一步失败都会自动回滚到原实例。实例的数据目录不受影响。
      </div>
    `,
    onConfirm: async () => {
      try {
        toast(`正在切换当前实例：${instanceId}（停旧 → 起新 → 探测）…`);
        await switchActive(instanceId);
        toast(`当前实例已切到 ${instanceId}`, "ok");
      } catch (error) {
        toast(`切换失败：${describeError(error)}`, "error");
      }
      await refreshModules();
    },
  });
}

async function confirmSource(instanceId: string): Promise<void> {
  const view = store.views.find((v) => v.instance.instance_id === instanceId);
  const git = view?.instance.git;
  const body = `
    <div class="alert">
      <b>这是本地源码目录，启动器没有验签</b>
      启动器只能确认目录当前状态，无法验证代码内容。确认后会记住这次的 HEAD，
      源码再变会重新要求确认。
    </div>
    <div class="fp">路径　${esc(view?.instance.source_path ?? "（未记录）")}
HEAD　${esc(git?.head ?? "（不是 git 仓库或读取失败）")}
分支　${esc(git?.branch ?? "—")}${git?.dirty ? "\n状态　工作区有未提交改动" : ""}</div>
  `;
  confirmModal({
    title: "确认源码现状并启动",
    subtitle: instanceId,
    bodyHtml: body,
    confirmLabel: "确认并启动",
    onConfirm: async () => {
      try {
        await confirmLocalSource(instanceId);
        toast("已记录当前源码状态", "ok");
        await startOne(instanceId);
        await refreshModules();
      } catch (error) {
        toast(`确认失败：${describeError(error)}`, "error");
      }
    },
  });
}

/**
 * 装依赖。返回是否成功，供「启动前顺手补依赖」决定要不要继续。
 *
 * 进度由后端按阶段推事件，这里只管开始与结束两个端点：点下去先落一行
 * 「准备开始」，避免前几秒看起来像没反应。
 */
async function prepareEnv(instanceId: string, allowOnline = true): Promise<boolean> {
  beginEnvJob(instanceId);
  patchEnvJob(instanceId);
  try {
    toast(
      allowOnline
        ? `正在安装依赖（允许联网）：${instanceId}…这一步可能要几分钟`
        : `正在安装依赖（离线，只用本机缓存）：${instanceId}…`,
    );
    const python = await prepareInstanceEnv(instanceId, allowOnline);
    endEnvJob(instanceId);
    toast(`依赖装好了：${python}`, "ok");
    return true;
  } catch (error) {
    const message = describeError(error);
    // 失败原因留在卡片上：toast 会自己消失，装依赖失败通常要看第二遍。
    endEnvJob(instanceId, message);
    toast(`安装依赖失败：${message}`, "error");
    return false;
  } finally {
    patchEnvJob(instanceId);
    await refreshModules();
  }
}

/** 切换实例的运行引擎。只改标记并停掉正在跑的实例，环境准备交给下一步。 */
async function switchEngine(instanceId: string, engine: "native" | "docker"): Promise<void> {
  const toDocker = engine === "docker";
  confirmModal({
    title: toDocker ? "改用 Docker 容器？" : "改用本机进程？",
    subtitle: instanceId,
    confirmLabel: "切换",
    bodyHtml: `
      <div class="alert">
        <b>会先停掉这个实例，再改运行方式</b>
        ${toDocker
          ? "切到容器后要先点「构建镜像」，构建完才能启动；镜像只在本机生成。"
          : "切回本机进程后要先点「安装依赖」，装完才能启动。已有的容器会保留数据目录。"}
        实例的数据目录不受影响；切换只改运行方式，不改包内容。
      </div>
    `,
    onConfirm: async () => {
      try {
        await setInstanceEngine(instanceId, engine);
        toast(toDocker ? "已切到容器，下一步先构建镜像" : "已切到本机进程，下一步先安装依赖", "ok");
        await refreshModules();
      } catch (error) {
        toast(`切换失败：${describeError(error)}`, "error");
      }
    },
  });
}

/** 管理页是主界面里的独立视图，不再弹独立窗口。 */
function openAdmin(moduleId: string): void {
  window.dispatchEvent(
    new CustomEvent("dounai:navigate", { detail: `admin:${moduleId}` }),
  );
}

function openLogsFor(instanceId: string): void {
  window.dispatchEvent(
    new CustomEvent("dounai:navigate", { detail: `logs:${instanceId}` }),
  );
}

async function toggleModule(moduleId: string): Promise<void> {
  const current = store.views.find((view) => view.instance.module_id === moduleId);
  const next = !(current?.disabled ?? false);
  const category = current?.instance.category ?? "optional";
  try {
    await setModuleEnabled(moduleId, next, category);
    toast(next ? `已启用 ${moduleId}` : `已停用 ${moduleId}（进程不会被自动停止）`, "ok");
  } catch (error) {
    toast(`操作失败：${describeError(error)}`, "error");
  }
  await refreshModules();
}

function askUninstall(instanceId: string): void {
  const view = store.views.find((v) => v.instance.instance_id === instanceId);
  if (!view) return;
  const name = moduleName(view.instance.module_id);
  confirmModal({
    title: `卸载 ${name}？`,
    subtitle: instanceId,
    danger: true,
    confirmLabel: "卸载并删除文件",
    bodyHtml: `
      <div class="alert">
        <b>会删除这个实例的包、venv 与日志</b>
        实例的数据目录（<code>data/</code>）按契约保留，不在这里删除。
      </div>
      <p class="cap" style="margin:0">上游模块自己的对话记录与记忆库不在启动器范围内，需要到模块里清除。</p>
    `,
    onConfirm: async () => {
      try {
        await uninstallModule(view.instance.module_id, view.instance.category, true);
        // 内嵌管理页还连着这个实例的服务，卸载后必须销毁，不能留一个孤儿视图。
        window.dispatchEvent(
          new CustomEvent("dounai:admin-unmount", { detail: view.instance.module_id }),
        );
        toast(`已卸载 ${name}`, "ok");
      } catch (error) {
        toast(`卸载失败：${describeError(error)}`, "error");
      }
      await refreshModules();
    },
  });
}

function askUnlink(moduleId: string): void {
  confirmModal({
    title: "解除登记？",
    subtitle: moduleId,
    confirmLabel: "解除登记",
    bodyHtml: `<p class="cap" style="margin:0">只是让启动器不再管理它。目录里的文件不会被删除，也不会被移动。</p>`,
    onConfirm: async () => {
      try {
        await removeLocalModule(moduleId);
        toast(`已解除登记 ${moduleId}`, "ok");
      } catch (error) {
        toast(`解除失败：${describeError(error)}`, "error");
      }
      await refreshModules();
    },
  });
}

function showInstanceDetail(instanceId: string): void {
  const view = store.views.find((v) => v.instance.instance_id === instanceId);
  if (!view) return;
  const i = view.instance;
  const rows: Array<[string, string]> = [
    ["instance_id", i.instance_id],
    ["module_id", i.module_id],
    ["role", i.role],
    ["变体 / 版本", `${i.variant} / v${i.version}`],
    ["来源", i.source_kind === "dir" ? `本地源码目录 ${i.source_path ?? ""}` : `zip 包`],
    ["验签判级", `${i.verdict}${i.verdict === "A" ? "（已验签）" : "（需确认）"}`],
    ["端口", view.port === null ? "无（shell/旁路）" : String(view.port)],
    ["当前实例", view.active ? "是" : "否"],
    ["安装时间", i.installed_at],
    ["确认时间", i.confirmed_at],
    ["发布者指纹", i.publisher_fp ?? "—"],
    [
      "依赖快照",
      view.env_pinned === null || view.env_pinned === undefined
        ? "未准备"
        : view.env_pinned
          ? "已由签名包的 pinned 哈希锚定"
          : "未锚定（包内没声明 snapshot_sha256，本次哈希由本地解析得出）",
    ],
    ["zip sha256", i.zip_sha256 ?? "—"],
    ["数据目录", i.data_dir ?? "—"],
  ];
  if (i.git) {
    rows.push(["git HEAD", i.git.head ?? "—"]);
    rows.push(["git 工作区", i.git.dirty ? "有未提交改动" : "干净"]);
  }
  if (view.snapshot) {
    rows.push(["phase", view.snapshot.phase]);
    rows.push(["health / contract", `${view.snapshot.health} / ${view.snapshot.contract}`]);
    rows.push(["退出码", view.snapshot.exit_code === null ? "—" : String(view.snapshot.exit_code)]);
    if (view.snapshot.last_error) rows.push(["最近错误", view.snapshot.last_error]);
  }

  openModal({
    title: "实例详情",
    subtitle: i.instance_id,
    wide: true,
    bodyHtml: rows
      .map(
        ([key, value]) =>
          `<div class="envrow"><span class="k">${esc(key)}</span><span class="v" style="white-space:normal;word-break:break-all">${esc(value)}</span></div>`,
      )
      .join(""),
    actions: [{ label: "关闭", tone: "quiet", autofocus: true }],
  });
}

/* ------------------------------------------------------------------ */

/** 模块目录已独立成「下载」视图；这里的按钮只负责导航，不弹模态。 */
function goToDownload(): void {
  window.dispatchEvent(new CustomEvent("dounai:navigate", { detail: "download" }));
}

/** 重新拉状态并重绘当前页（生命周期事件与动作完成后都走这里）。 */
export async function refreshModules(): Promise<void> {
  try {
    await refreshViews();
  } catch (error) {
    toast(`读取实例状态失败：${describeError(error)}。稍后重试，或重启启动器。`, "error");
    return;
  }
  const body = document.getElementById("pbody");
  const head = document.getElementById("phead");
  if (body && head && body.dataset.view === "modules") {
    renderHead(head);
    renderBody(body);
  }
  window.dispatchEvent(new CustomEvent("dounai:views-updated"));
}
