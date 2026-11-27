/**
 * 导入本地：两条互不相同的路。
 *
 * 1. 本地包（.zip）：按离线包安装，验签、判级、解压到包目录，可卸载。
 * 2. 本地目录：只登记，不复制也不删除文件——这句话必须出现在页面上，
 *    因为「导入」在别的软件里通常意味着搬运。
 */

import {
  addLocalModule,
  addLocalModulesBulk,
  convertV1Manifest,
  enableDevMode,
  inspectLocalPackage,
  installLocalPackage,
  isDesktop,
  onPackageDrop,
  pickDirectory,
  pickPackageFile,
  previewV1Manifest,
  removeLocalModule,
  scanLocalModules,
  type LocalPackagePreview,
  type ScanCandidate,
  type V1Options,
  type V1Preview,
  type V1Role,
} from "../../bridge.js";
import { bindActions, confirmModal, esc, openModal, toast } from "../dom.js";
import { icon } from "../icons.js";
import { describeError, refreshViews, store } from "../store.js";
import type { ViewSlots } from "./modules.js";

type Role = "input" | "llm" | "output" | "shell" | "auxiliary";

const ROLE_TITLE: Record<Role, string> = {
  input: "输入",
  llm: "模型",
  output: "输出",
  shell: "总装",
  auxiliary: "旁路",
};

const dirState: {
  root: string;
  candidates: ScanCandidate[];
  /** 扫描或登记的结果说明；空串表示还没做过动作。 */
  note: string;
  busy: boolean;
} = {
  root: "",
  candidates: [],
  note: "",
  busy: false,
};

const pkgState: {
  path: string;
  preview: LocalPackagePreview | null;
  note: string;
  busy: boolean;
} = {
  path: "",
  preview: null,
  note: "",
  busy: false,
};

export function renderImport(slots: ViewSlots): void {
  renderHead(slots.head);
  renderBody(slots.body);
}

function renderHead(head: HTMLElement): void {
  head.innerHTML = `
    <div>
      <h1>导入本地</h1>
      <div class="sub">装一个离线包，或登记你已有的源码目录</div>
    </div>
    <div class="sp">
      <button class="btn btn--sm" type="button" data-act="goto-modules">返回模块</button>
    </div>
  `;
  bindActions(head, [{ act: "goto-modules", run: () => navigate("modules") }]);
}

function renderBody(body: HTMLElement): void {
  body.innerHTML = `
    <div class="field">
      <label for="pkg-path">模块包（.zip）</label>
      <div class="dropzone" id="pkg-drop" data-drag="off">
        <div class="dropzone__hint">
          <b>把 .zip 拖到这里</b>
          <span>也可以直接粘贴完整路径，例如 <code>D:\\下载\\omninexus-0.3.4.zip</code></span>
        </div>
        <div class="toolbar" style="margin:0">
          <input id="pkg-path" class="input grow" type="text" spellcheck="false"
                 placeholder="选择、拖入或粘贴一个 .zip 的路径" value="${esc(pkgState.path)}" />
          <button class="btn" type="button" data-act="pick">选择文件…</button>
          <button class="btn btn--primary" type="button" data-act="inspect">检查</button>
        </div>
      </div>
      <div class="cap">选好包后先点「检查」：会读包内清单，告诉你装的是什么、谁签的名、要不要你确认。检查不会写入任何文件。</div>
    </div>

    <div id="pkg-result" style="margin-top:14px"></div>

    <div class="field" style="margin-top:26px">
      <label for="import-root">模块目录（源码，含 manifest.json）</label>
      <div class="toolbar" style="margin-bottom:0">
        <input id="import-root" class="input grow" type="text" spellcheck="false"
               placeholder="例如 E:\\Dounai-ai\\OmniNexus" value="${esc(dirState.root)}" />
        <button class="btn" type="button" data-act="pick-dir" ${dirState.busy ? "disabled" : ""}>选择目录…</button>
        <button class="btn" type="button" data-act="scan" ${dirState.busy ? "disabled" : ""}>扫描目录</button>
        <button class="btn btn--primary" type="button" data-act="add" ${dirState.busy ? "disabled" : ""}>登记目录</button>
      </div>
      <div class="cap">扫描会读取该目录和它下面一层子目录，找出含 <code>manifest.json</code> 的模块。模型权重（.gguf、.safetensors）不是模块，扫描不会列出。</div>
      ${
        store.devMode
          ? ""
          : `<div class="alert" style="margin:10px 0 0">
        <b>本地目录登记还没开启</b>
        <div style="display:flex;gap:10px;align-items:center;flex-wrap:wrap;margin-top:6px">
          <span>开启后本次会话内可以登记任意目录，重启启动器即失效。</span>
          <button class="btn btn--sm btn--primary" type="button" data-act="enable-dev">开启本地目录登记</button>
        </div>
      </div>`
      }
    </div>

    <div class="alert" style="margin:14px 0">
      <b>第三方与本地源码模块不在沙箱内</b>
      <div>这些模块以你的权限运行，启动器只能约束进程与端口，不能限制模块读写本机文件。只装或只登记你信任来源的东西。</div>
    </div>

    <div id="import-result"></div>
  `;

  const pkgInput = body.querySelector<HTMLInputElement>("#pkg-path");
  pkgInput?.addEventListener("input", () => {
    pkgState.path = pkgInput.value;
  });
  pkgInput?.addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    void inspect();
  });

  const input = body.querySelector<HTMLInputElement>("#import-root");
  input?.addEventListener("input", () => {
    dirState.root = input.value;
  });

  bindActions(body, [
    { act: "pick", run: () => pick() },
    { act: "inspect", run: () => inspect() },
    { act: "install", run: () => install() },
    { act: "drop-preview", run: () => dropPreview() },
    { act: "goto-modules", run: () => navigate("modules") },
    { act: "pick-dir", run: () => pickDir() },
    { act: "scan", run: () => scan() },
    { act: "add", run: () => addOne(dirState.root) },
    { act: "add-path", run: (node) => addOne(node.dataset.path ?? "") },
    { act: "complete-v1", run: (node) => openV1Wizard(node.dataset.path ?? "") },
    { act: "bulk-add", run: () => addAllPending() },
    { act: "unlink", run: (node) => unlink(node.dataset.id ?? "") },
    {
      // 本地目录登记原来只藏在「设置 → 诊断」最末一组，用户走不到那里，
      // 点「登记目录」只会收到「本地模块登记未开启」。开关放到出错的地方。
      act: "enable-dev",
      run: async () => {
        try {
          const info = await enableDevMode();
          store.devMode = info.enabled;
          toast("本地目录登记已开启，本次会话有效", "ok");
          renderBody(body);
        } catch (error) {
          toast(`开启失败：${describeError(error)}`, "error");
        }
      },
    },
  ]);

  renderPkgResult();
  renderResult();
  void wireDrop();
}

/* ------------------------------------------------------------------ */
/* 本地包                                                              */
/* ------------------------------------------------------------------ */

/**
 * 拖拽监听只注册一次。
 *
 * 事件挂在窗口上而不是某个 DOM 节点上（Tauri 在 OS 层拦截拖拽），
 * 所以视图来回切换时重复注册会叠加回调；用模块级标记挡住。
 */
let dropWired = false;

async function wireDrop(): Promise<void> {
  if (dropWired) return;
  dropWired = true;
  try {
    await onPackageDrop({
      onEnter: () => setDragState(true),
      onLeave: () => setDragState(false),
      onDrop: (paths) => acceptDrop(paths),
    });
  } catch {
    // 注册失败不影响手动选择与粘贴路径，静默降级。
    dropWired = false;
  }
}

function setDragState(on: boolean): void {
  const zone = document.getElementById("pkg-drop");
  if (zone) zone.dataset.drag = on ? "on" : "off";
}

/** 拖进来的可能是好几个文件或一个目录：只认第一个 .zip，其余说清楚。 */
function acceptDrop(paths: string[]): void {
  const zips = paths.filter((path) => path.toLowerCase().endsWith(".zip"));
  const zip = zips[0];
  if (!zip) {
    const first = paths[0] ?? "";
    pkgState.note = first
      ? `拖进来的不是 .zip：${first}。模块包是一个 .zip 文件，不是解压后的目录。`
      : "没有拿到拖入的文件，改用「选择文件…」或直接粘贴路径。";
    renderPkgResult();
    toast("需要一个 .zip 模块包", "error");
    return;
  }
  pkgState.path = zip;
  // 在别的页面拖入文件也接住：先切到导入页，再按同一套流程检查。
  if (!document.getElementById("pkg-drop")) navigate("import");
  const input = document.getElementById("pkg-path") as HTMLInputElement | null;
  if (input) input.value = zip;
  if (zips.length > 1) {
    toast(`一次只检查一个包，已选 ${zip.split(/[\\/]/).pop()}`, "ok");
  }
  void inspect();
}

function renderPkgResult(): void {
  const host = document.getElementById("pkg-result");
  if (!host) return;

  if (!isDesktop()) {
    host.innerHTML = `
      <div class="placeholder">
        <span class="ph-ico">${icon("import", 18)}</span>
        <b>浏览器模式不能安装模块包</b>
        <p>装包要写程序目录和 <code>installed.json</code>，只有桌面端能做。用启动器打开这个页面再试。</p>
      </div>
    `;
    return;
  }

  if (pkgState.busy) {
    host.innerHTML = `
      <div class="placeholder">
        <span class="ph-ico">${icon("import", 18)}</span>
        <b>正在读包…</b>
        <p>正在校验整包哈希并解出清单，几秒内完成。</p>
      </div>
    `;
    return;
  }

  const preview = pkgState.preview;
  if (!preview) {
    host.innerHTML = `
      <div class="placeholder">
        <span class="ph-ico">${icon("import", 18)}</span>
        <b>还没有检查过包</b>
        <p>点「选择文件…」挑一个 .zip，再点「检查」。看清内容与签名后再决定装不装。</p>
      </div>
      ${pkgState.note ? `<div class="cap" style="margin-top:10px">${esc(pkgState.note)}</div>` : ""}
    `;
    return;
  }

  const blocked = preview.verdict === "D";
  const rows = [
    [
      "模块",
      `${esc(preview.name)} <span class="cap" style="margin:0">${esc(preview.module_id)} · ${esc(preview.variant)}</span>`,
    ],
    ["版本", `${esc(preview.version)} · 包修订 ${preview.package_seq}`],
    ["角色", esc(ROLE_TITLE[preview.role as Role] ?? preview.role)],
    ["内容", `${preview.files} 个文件 · ${fmtBytes(preview.bytes)}`],
    ["签名", trustStatus(preview)],
    ["整包哈希", `<code style="font-size:11px">${esc(preview.sha256)}</code>`],
  ]
    .map(
      ([k, v]) => `
      <div class="envrow">
        <span class="k">${k}</span>
        <span class="v">${v}</span>
      </div>
    `,
    )
    .join("");

  // 判级原因由 UI 自己说人话：core 的 reason 是给日志看的，含「确认前必须展示」
  // 这类机制说明，直接摆到界面上不成句。只有 D 类的拒绝原因原样展示。
  const warnings = [
    preview.replace_existing
      ? "这台机器上已经装过这个模块的同一个版本，继续会覆盖原有包目录；模块的数据目录不受影响。"
      : "",
  ]
    .filter(Boolean)
    .map((text) => `<div class="cap" style="margin:6px 0 0">${text}</div>`)
    .join("");

  host.innerHTML = `
    <div class="envlist">${rows}</div>
    ${warnings}
    <div class="toolbar" style="margin-top:12px">
      <span class="cap" style="margin:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(preview.path)}</span>
      <span class="sp"></span>
      <button class="btn btn--sm btn--quiet" type="button" data-act="drop-preview">换一个包</button>
      ${
        blocked
          ? ""
          : `<button class="btn btn--primary btn--sm" type="button" data-act="install">${
              preview.needs_confirmation ? "确认并安装" : "安装"
            }</button>`
      }
    </div>
    ${blocked ? `<div class="alert" style="margin-top:10px"><b>这个包不能安装</b><div>${esc(preview.reason)}</div></div>` : ""}
    ${pkgState.note ? `<div class="cap" style="margin-top:10px">${esc(pkgState.note)}</div>` : ""}
  `;
}

/** 把判级翻译成人话；B 类必须展示完整指纹，这条在弹窗里做。 */
function trustStatus(preview: LocalPackagePreview): string {
  if (preview.verdict === "A") {
    return `<span class="chip chip--run">签名有效</span> <span class="cap" style="margin:0">发布者公钥已登记</span>`;
  }
  if (preview.verdict === "B") {
    return `<span class="chip chip--warn">未登记的发布者</span> <span class="cap" style="margin:0">签名有效，但这台机器第一次见到它</span>`;
  }
  if (preview.verdict === "C") {
    return `<span class="chip chip--warn">未签名</span> <span class="cap" style="margin:0">来源无法验证</span>`;
  }
  return `<span class="chip chip--fail">已拒绝</span> <span class="cap" style="margin:0">发布者公钥已撤销或包格式不可信</span>`;
}

async function pick(): Promise<void> {
  try {
    const path = await pickPackageFile();
    if (!path) return;
    pkgState.path = path;
    const input = document.getElementById("pkg-path") as HTMLInputElement | null;
    if (input) input.value = path;
    await inspect();
  } catch (error) {
    pkgState.note = `选择文件失败：${describeError(error)}`;
    renderPkgResult();
    toast("选择文件失败，原因见下方说明", "error");
  }
}

async function inspect(): Promise<void> {
  // 以输入框为准：粘贴的路径可能没触发 input（右键菜单、拖入文本等）。
  const field = document.getElementById("pkg-path") as HTMLInputElement | null;
  if (field) pkgState.path = field.value;
  const path = pkgState.path.trim();
  if (!path) {
    toast("先选择一个 .zip 再检查", "error");
    return;
  }
  pkgState.busy = true;
  pkgState.preview = null;
  pkgState.note = "";
  renderPkgResult();
  try {
    pkgState.preview = await inspectLocalPackage(path);
  } catch (error) {
    pkgState.note = `读包失败：${describeError(error)}。确认这个文件是完整的 .zip 模块包。`;
    toast("读包失败，原因见下方说明", "error");
  } finally {
    pkgState.busy = false;
    renderPkgResult();
  }
}

function install(): void {
  const preview = pkgState.preview;
  if (!preview) return;

  if (!preview.needs_confirmation) {
    void doInstall(preview, false);
    return;
  }

  confirmModal({
    title: "确认安装未验证的包",
    subtitle: `${preview.module_id} · ${preview.version}`,
    bodyHtml: `
      <p>${
        preview.verdict === "C"
          ? "这个包没有签名，来源无法验证。"
          : "签名有效，但这台机器第一次见到这个发布者。"
      }</p>
      ${
        preview.publisher_fp
          ? `<p class="cap" style="margin:8px 0 0">发布者公钥指纹</p>
             <p style="font-family:var(--mono);font-size:11px;word-break:break-all;margin:4px 0 0">${esc(preview.publisher_fp)}</p>`
          : ""
      }
      <p class="cap" style="margin:10px 0 0">装进来的模块以你的权限运行，不受沙箱限制。确认来源可信再继续。</p>
    `,
    confirmLabel: "确认并安装",
    danger: true,
    onConfirm: () => doInstall(preview, true),
  });
}

async function doInstall(preview: LocalPackagePreview, confirm: boolean): Promise<void> {
  pkgState.busy = true;
  pkgState.note = "";
  renderPkgResult();
  try {
    const result = await installLocalPackage(preview.path, preview.sha256, confirm);
    pkgState.preview = null;
    pkgState.note = `已安装 ${result.module_id}（${result.files} 个文件，${fmtBytes(result.bytes)}）${
      result.replaced ? "，覆盖了原有包目录" : ""
    }${result.activated ? "，已设为该角色的主实例" : ""}。回模块页先点「安装依赖」，装完再启动。`;
    toast(`已安装 ${result.module_id}`, "ok");
    await refreshViews();
    window.dispatchEvent(new CustomEvent("dounai:views-updated"));
  } catch (error) {
    pkgState.note = `安装失败：${describeError(error)}`;
    toast("安装失败，原因见下方说明", "error");
  } finally {
    pkgState.busy = false;
    renderPkgResult();
  }
}

function dropPreview(): void {
  pkgState.preview = null;
  pkgState.note = "";
  renderPkgResult();
}

/* ------------------------------------------------------------------ */
/* 本地目录                                                            */
/* ------------------------------------------------------------------ */

function renderResult(): void {
  const host = document.getElementById("import-result");
  if (!host) return;

  if (!isDesktop()) {
    host.innerHTML = `
      <div class="placeholder">
        <span class="ph-ico">${icon("import", 18)}</span>
        <b>浏览器模式不能登记目录</b>
        <p>登记要读写 <code>installed.json</code>，只有桌面端能做。用启动器打开这个页面再试。</p>
      </div>
    `;
    return;
  }

  if (dirState.candidates.length === 0) {
    host.innerHTML = `
      <div class="placeholder">
        <span class="ph-ico">${icon("import", 18)}</span>
        <b>还没有扫描结果</b>
        <p>填一个目录后点「扫描目录」，找到的模块会列在这里，可以逐个登记，也可以一次全部登记。</p>
      </div>
      ${dirState.note ? `<div class="cap" style="margin-top:10px">${esc(dirState.note)}</div>` : ""}
    `;
    return;
  }

  const { pending, v1Pending, blocked } = classifyCandidates(dirState.candidates);
  const locked = dirState.busy ? "disabled" : "";
  const rows = dirState.candidates
    .map(
      (item) => `
      <div class="envrow">
        <span class="k">${item.registered ? "已登记" : "待登记"}</span>
        <span class="v">${esc(item.name)}</span>
        <span class="cap">${esc(item.instance_module_id ?? item.module_id)} · ${esc(item.version)}</span>
        <span class="sp"></span>
        <span class="chip ${item.v1 && !item.registered ? "chip--warn" : item.problem ? "chip--fail" : item.signed ? "chip--run" : "chip--warn"}">${item.v1 && !item.registered ? "旧版清单" : item.problem ? "清单不兼容" : item.signed ? "已签名" : "未签名"}</span>
        <span class="cap" style="max-width:320px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(item.path)}</span>
        ${
          item.registered
            ? `<button class="btn btn--sm btn--quiet" type="button" data-act="unlink" data-id="${esc(item.instance_module_id ?? item.module_id)}" ${locked}>解除登记</button>`
            : item.v1
              ? `<button class="btn btn--sm" type="button" data-act="complete-v1" data-path="${esc(item.path)}" ${locked}>补齐清单</button>`
              : item.problem
                ? `<button class="btn btn--sm" type="button" disabled>不可登记</button>`
                : `<button class="btn btn--sm" type="button" data-act="add-path" data-path="${esc(item.path)}" ${locked}>登记</button>`
        }
      </div>
      ${item.problem && !item.registered ? `<div class="cap" style="margin:2px 0 8px">${esc(item.v1 ? "旧版 v1 清单：点「补齐清单」把缺的字段补成 module-v2，再登记。" : item.problem)}</div>` : ""}
    `,
    )
    .join("");

  host.innerHTML = `
    <div class="toolbar">
      <span class="cap" style="margin:0">找到 ${dirState.candidates.length} 个候选，${pending.length} 个可登记${v1Pending.length > 0 ? `，${v1Pending.length} 个待补齐` : ""}${blocked.length > 0 ? `，${blocked.length} 个清单不兼容` : ""}。</span>
      <span class="sp"></span>
      ${
        pending.length > 0
          ? `<button class="btn btn--primary btn--sm" type="button" data-act="bulk-add" ${locked}>全部登记（${pending.length}）</button>`
          : ""
      }
    </div>
    <div class="envlist">${rows}</div>
    ${dirState.note ? `<div class="cap">${esc(dirState.note)}</div>` : ""}
  `;
}

/** 忙碌时锁住本页的目录按钮，并立刻把提示画出来。命令已不占主线程，界面刷得动。 */
function setDirBusy(busy: boolean): void {
  dirState.busy = busy;
  for (const act of ["scan", "add", "add-path", "complete-v1", "bulk-add"]) {
    document
      .querySelectorAll<HTMLButtonElement>(`button[data-act="${act}"]`)
      .forEach((button) => {
        button.disabled = busy;
      });
  }
  renderResult();
}

async function pickDir(): Promise<void> {
  if (dirState.busy) return;
  try {
    const path = await pickDirectory();
    if (!path) return;
    dirState.root = path;
    const input = document.getElementById("import-root") as HTMLInputElement | null;
    if (input) input.value = path;
    // 开关未开时只填路径：直接扫描会被后端拒绝，报错指向错误的地方。
    if (!store.devMode) {
      toast("目录已选好，先开启本地目录登记再扫描", "ok");
      return;
    }
    await scan();
  } catch (error) {
    toast(`选择目录失败：${describeError(error)}`, "error");
  }
}

async function scan(): Promise<void> {
  if (dirState.busy) return;
  if (!dirState.root.trim()) {
    toast("先填一个目录路径再扫描", "error");
    return;
  }
  dirState.note = "正在扫描…";
  setDirBusy(true);
  try {
    dirState.candidates = await scanLocalModules(dirState.root.trim());
    dirState.note =
      dirState.candidates.length === 0
        ? "这个目录里没有含 manifest.json 的模块。确认路径指向模块目录或它的上级目录。"
        : "";
  } catch (error) {
    dirState.candidates = [];
    dirState.note = `扫描失败：${describeError(error)}。确认路径存在并且可以读取。`;
    toast("扫描失败，原因见列表上方说明", "error");
  } finally {
    setDirBusy(false);
  }
}

async function addOne(path: string): Promise<void> {
  if (dirState.busy) return;
  if (!path.trim()) {
    toast("先填一个目录路径再登记", "error");
    return;
  }
  dirState.note = "正在登记…";
  setDirBusy(true);
  try {
    const view = await addLocalModule(path.trim());
    toast(`已登记 ${view.module_id}`, "ok");
    await afterChange(`已登记 ${view.module_id}。模块页里可以启动它。`);
  } catch (error) {
    // 后端错误本身可能已经带句号，直接拼会出现「。。」。
    const reason = describeError(error).replace(/。$/, "");
    // 用户直接填路径点「登记目录」是最常见的一条路。v1 清单不该停在
    // 一句报错上，直接把补齐向导送到他面前。
    if (reason.includes("旧版 v1 manifest")) {
      dirState.note = "";
      renderResult();
      openV1Wizard(path.trim());
      return;
    }
    dirState.note = reason.includes("未开启")
      ? `登记失败：${reason}。点这一节里的「开启本地目录登记」再试。`
      : `登记失败：${reason}`;
    renderResult();
    toast("登记失败，原因见列表上方说明", "error");
  } finally {
    setDirBusy(false);
  }
}

async function addAllPending(): Promise<void> {
  if (dirState.busy) return;
  const paths = dirState.candidates
    .filter((item) => !item.registered && !item.problem)
    .map((item) => item.path);
  if (paths.length === 0) return;
  dirState.note = `正在登记 ${paths.length} 个目录…`;
  setDirBusy(true);
  try {
    const results = await addLocalModulesBulk(paths);
    const failed = results.filter((item) => !item.ok);
    dirState.note =
      failed.length === 0
        ? `已登记 ${results.length} 个模块。`
        : `成功 ${results.length - failed.length} 个，失败 ${failed.length} 个：${failed
            .map((item) => `${item.path}（${item.error ?? "未知原因"}）`)
            .join("；")}`;
    await afterChange(dirState.note);
  } catch (error) {
    dirState.note = `批量登记失败：${describeError(error)}`;
    renderResult();
    toast("批量登记失败，原因见列表上方说明", "error");
  } finally {
    setDirBusy(false);
  }
}

/* ------------------------------------------------------------------ */
/* 旧版 v1 清单补齐向导                                                */
/* ------------------------------------------------------------------ */

const V1_ROLES: V1Role[] = ["input", "llm", "output", "shell", "auxiliary"];

export interface CandidateGroups {
  pending: ScanCandidate[];
  v1Pending: ScanCandidate[];
  blocked: ScanCandidate[];
}

/** v1 清单有 problem，但不是「不兼容」：它能进补齐向导，不能进批量登记。 */
export function classifyCandidates(items: ScanCandidate[]): CandidateGroups {
  return {
    pending: items.filter((item) => !item.registered && !item.problem),
    v1Pending: items.filter((item) => !item.registered && item.v1),
    blocked: items.filter((item) => !item.registered && item.problem && !item.v1),
  };
}

export function readV1Options(root: HTMLElement): V1Options {
  const val = (id: string) =>
    (
      root.querySelector<HTMLInputElement | HTMLSelectElement>(`#${id}`)?.value ?? ""
    ).trim();
  const role = val("v1-role") as V1Role;
  const deps = val("v1-deps");
  const ports = val("v1-ports")
    .split(/[,\s]+/)
    .map(Number)
    .filter((n) => Number.isInteger(n) && n > 0 && n <= 65535);
  return {
    module_id: val("v1-module-id"),
    role,
    variant: val("v1-variant"),
    ports,
    deps_kind: role === "shell" || deps === "" ? null : (deps as V1Options["deps_kind"]),
    deps_path: val("v1-deps-path"),
    command: val("v1-command"),
    auxiliary_kind: role === "auxiliary" ? val("v1-aux") || "tooling" : null,
  };
}

export function v1Form(p: V1Preview): string {
  const o = p.options;
  const roleOptions = V1_ROLES.map(
    (r) =>
      `<option value="${r}" ${r === o.role ? "selected" : ""}>${ROLE_TITLE[r]}（${r}）</option>`,
  ).join("");
  const depsOptions = [
    ["pyproject", "pyproject.toml"],
    ["uv_lock", "uv.lock"],
    ["requirements", "requirements.txt"],
    ["", "不装依赖（总装角色）"],
  ]
    .map(
      ([value, label]) =>
        `<option value="${value}" ${(o.deps_kind ?? "") === value ? "selected" : ""}>${label}</option>`,
    )
    .join("");
  const auxOptions = ["memory", "search", "tooling", "observability"]
    .map(
      (k) =>
        `<option value="${k}" ${o.auxiliary_kind === k ? "selected" : ""}>${k}</option>`,
    )
    .join("");
  return `
    <div class="alert" style="margin:0 0 12px">
      <b>这一步只用于导入本地目录</b>
      <div>运行时只认 module-v2。旧清单当预填素材，确认后生成一份完整的新清单；生成的清单写在数据根，源码目录不会被修改。</div>
    </div>
    <div style="display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:10px">
      <div class="field" style="margin:0">
        <label for="v1-module-id">模块标识（namespace/name）</label>
        <input id="v1-module-id" class="input" type="text" spellcheck="false" value="${esc(o.module_id)}" />
        <div class="cap">namespace 只是命名，不是信任凭证。</div>
      </div>
      <div class="field" style="margin:0">
        <label for="v1-role">角色</label>
        <select id="v1-role" class="input">${roleOptions}</select>
        <div class="cap">决定端口和链路位置，按 v1 的健康地址预填。</div>
      </div>
      <div class="field" style="margin:0">
        <label for="v1-variant">变体</label>
        <input id="v1-variant" class="input" type="text" spellcheck="false" value="${esc(o.variant)}" />
      </div>
      <div class="field" style="margin:0">
        <label for="v1-ports">规范端口</label>
        <input id="v1-ports" class="input" type="text" spellcheck="false" value="${esc(o.ports.join(", "))}" />
        <div class="cap">留空表示不占规范端口；备用端口由启动器分配。</div>
      </div>
      <div class="field" style="margin:0">
        <label for="v1-deps">依赖准备方式</label>
        <select id="v1-deps" class="input">${depsOptions}</select>
        <div class="cap">首次启动会在实例目录重建虚拟环境。</div>
      </div>
      <div class="field" style="margin:0">
        <label for="v1-deps-path">依赖文件（包内相对路径）</label>
        <input id="v1-deps-path" class="input" type="text" spellcheck="false" value="${esc(o.deps_path)}" />
      </div>
      <div class="field" style="margin:0">
        <label for="v1-aux">旁路类型（仅 auxiliary 角色）</label>
        <select id="v1-aux" class="input">${auxOptions}</select>
      </div>
    </div>
    <div class="field" style="margin:12px 0 0">
      <label for="v1-command">启动命令</label>
      <input id="v1-command" class="input" type="text" spellcheck="false" value="${esc(o.command)}" />
      <div class="cap">v1 把解释器写死在源码目录的 .venv；v2 用 {venv_python} 指向启动器准备的环境。总装角色用 {module_dir}。</div>
    </div>
    <div class="field" style="margin:12px 0 0">
      <label>生成的 module-v2 清单（就是落盘内容）</label>
      <pre id="v1-json" style="max-height:190px;overflow:auto;margin:0;padding:10px;background:var(--panel);border:1px solid var(--line-2);border-radius:var(--r-s);font-size:12px;line-height:1.5;white-space:pre-wrap;word-break:break-word;color:var(--fg)"></pre>
    </div>
    <div id="v1-problem" class="alert" style="margin:10px 0 0" hidden></div>
    <ul id="v1-warnings" class="cap" style="margin:10px 0 0;padding-left:18px;line-height:1.7"></ul>
  `;
}

function openV1Wizard(path: string): void {
  let current: V1Preview | null = null;
  let seq = 0;
  let timer: number | undefined;

  const confirmButton = (root: HTMLElement) =>
    root.querySelector<HTMLButtonElement>('[data-modal-act="1"]');

  const paint = (root: HTMLElement, p: V1Preview): void => {
    const json = root.querySelector<HTMLElement>("#v1-json");
    if (json) json.textContent = p.manifest_text;
    const problem = root.querySelector<HTMLElement>("#v1-problem");
    if (problem) {
      problem.hidden = !p.problem;
      problem.textContent = p.problem ? `这份清单还不能登记：${p.problem}` : "";
    }
    const warnings = root.querySelector<HTMLElement>("#v1-warnings");
    if (warnings) {
      warnings.innerHTML = p.warnings.map((w) => `<li>${esc(w)}</li>`).join("");
    }
    const button = confirmButton(root);
    if (button) button.disabled = p.problem !== null;
  };

  const refresh = async (root: HTMLElement, options: V1Options): Promise<void> => {
    const ticket = ++seq;
    const button = confirmButton(root);
    if (button) button.disabled = true;
    try {
      const p = await previewV1Manifest(path, options);
      if (ticket !== seq) return;
      current = p;
      paint(root, p);
    } catch (error) {
      if (ticket !== seq) return;
      const problem = root.querySelector<HTMLElement>("#v1-problem");
      if (problem) {
        problem.hidden = false;
        problem.textContent = `无法预览：${describeError(error)}`;
      }
      const btn = confirmButton(root);
      if (btn) btn.disabled = true;
    }
  };

  openModal({
    title: "补齐 module-v2 清单",
    subtitle: path,
    wide: true,
    footNote: "只用于导入本地目录；生成物写在数据根",
    bodyHtml: `<div id="v1-wizard"><div class="cap">正在读取旧版清单…</div></div>`,
    actions: [
      { label: "取消", tone: "quiet", autofocus: true },
      {
        label: "生成并登记",
        tone: "primary",
        onClick: async (root) => {
          if (!current || current.problem) {
            toast("先把清单里的问题改好", "error");
            return false;
          }
          const host = root.querySelector<HTMLElement>("#v1-wizard");
          const options = host ? readV1Options(host) : current.options;
          try {
            const view = await convertV1Manifest(
              current.path,
              current.source_sha256,
              options,
            );
            toast(`已登记 ${view.module_id}`, "ok");
            await afterChange(
              `已补齐并登记 ${view.module_id}。生成的清单在数据根，源码目录未改动；首次启动要装依赖。`,
            );
            return;
          } catch (error) {
            toast(`补齐失败：${describeError(error)}`, "error");
            return false;
          }
        },
      },
    ],
    onMount: (root) => {
      void (async () => {
        const host = root.querySelector<HTMLElement>("#v1-wizard");
        if (!host) return;
        try {
          const first = await previewV1Manifest(path, null);
          current = first;
          host.innerHTML = v1Form(first);
          paint(root, first);
          const schedule = () => {
            window.clearTimeout(timer);
            timer = window.setTimeout(() => void refresh(root, readV1Options(host)), 220);
          };
          host.addEventListener("input", schedule);
          host.addEventListener("change", schedule);
        } catch (error) {
          host.innerHTML = `<div class="alert">读取旧版清单失败：${esc(describeError(error))}</div>`;
          const button = confirmButton(root);
          if (button) button.disabled = true;
        }
      })();
    },
  });
}

function unlink(moduleId: string): void {
  const name = store.views.find((view) => view.instance.module_id === moduleId)?.instance.module_id;
  confirmModal({
    title: "解除登记",
    subtitle: moduleId,
    bodyHtml: `<p>解除后启动器不再管理这个模块。目录里的文件不会被删除，之后可以重新登记。</p>
      <p class="cap" style="margin:8px 0 0">目标：${esc(name ?? moduleId)}</p>`,
    confirmLabel: "解除登记",
    danger: true,
    onConfirm: async () => {
      try {
        await removeLocalModule(moduleId);
        await afterChange(`已解除登记 ${moduleId}。目录里的文件仍然保留。`);
      } catch (error) {
        toast(`解除登记失败：${describeError(error)}`, "error");
      }
    },
  });
}

/** 动作完成后重新扫描一遍并刷新全局视图，让行状态与实际一致。 */
async function afterChange(note: string): Promise<void> {
  dirState.note = note;
  await refreshViews();
  try {
    dirState.candidates = await scanLocalModules(dirState.root.trim());
  } catch {
    // 扫描失败不影响登记结果，保留上一次的候选列表。
  }
  renderResult();
  window.dispatchEvent(new CustomEvent("dounai:views-updated"));
}

function fmtBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

function navigate(view: string): void {
  window.dispatchEvent(new CustomEvent("dounai:navigate", { detail: view }));
}

// 模块被 main.ts 静态引入，加载即注册：这样在别的页面拖入 .zip 也能接住，
// 不必先打开导入页。视图重新渲染时 wireDrop 会直接返回。
void wireDrop();
