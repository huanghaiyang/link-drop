import "./style.css";
import { DownloadManager, type DownloadTask } from "./downloader";
import { UploadManager, type UploadTask } from "./uploader";
import {
  directionLabel,
  extOf,
  formatClock,
  formatElapsed,
  formatRelative,
  formatSize,
  formatSpeed,
  formatTimeCompact,
  modeLabel,
  percentOf,
  stateLabel,
} from "./format";
import type { ClientInfo, InboxItem, LibraryItem, LogsResponse, Snapshot, Transfer, TransferState } from "./types";

// ---------------------------------------------------------------------------
// 基础工具
// ---------------------------------------------------------------------------

const $ = <T extends HTMLElement = HTMLElement>(id: string): T => document.getElementById(id) as T;

function esc(value: unknown): string {
  return String(value ?? "").replace(/[&<>"']/g, (ch) => {
    switch (ch) {
      case "&":
        return "&amp;";
      case "<":
        return "&lt;";
      case ">":
        return "&gt;";
      case '"':
        return "&quot;";
      default:
        return "&#39;";
    }
  });
}

function svg(inner: string): string {
  return `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${inner}</svg>`;
}

const ICONS: Record<string, string> = {
  download: svg('<path d="M12 3v12"/><path d="M7 10l5 5 5-5"/><path d="M4 20h16"/>'),
  bolt: svg('<path d="M13 2L4 14h7l-1 8 9-12h-7l1-8z"/>'),
  copy: svg('<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h10"/>'),
  pause: svg('<rect x="6" y="5" width="4" height="14" rx="1"/><rect x="14" y="5" width="4" height="14" rx="1"/>'),
  play: svg('<path d="M7 5l12 7-12 7V5z"/>'),
  save: svg('<path d="M12 3v12"/><path d="M7 10l5 5 5-5"/><path d="M4 20h16"/>'),
  trash: svg('<path d="M4 7h16"/><path d="M10 11v6M14 11v6"/><path d="M6 7l1 13h10l1-13"/><path d="M9 7V4h6v3"/>'),
  x: svg('<path d="M6 6l12 12M18 6L6 18"/>'),
  refresh: svg('<path d="M20 11a8 8 0 0 0-14.9-3M4 4v4h4"/><path d="M4 13a8 8 0 0 0 14.9 3M20 20v-4h-4"/>'),
  folder: svg('<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z"/>'),
  search: svg('<circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/>'),
  file: svg('<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8l-5-5z"/><path d="M14 3v5h5"/>'),
  image: svg('<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="M21 16l-5-5-8 8"/>'),
  video: svg('<rect x="3" y="5" width="13" height="14" rx="2"/><path d="M16 10l5-3v10l-5-3"/>'),
  audio: svg('<path d="M9 18V6l10-2v12"/><circle cx="6" cy="18" r="3"/><circle cx="16" cy="16" r="3"/>'),
  archive: svg('<rect x="3" y="4" width="18" height="5" rx="1.5"/><path d="M5 9v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V9"/><path d="M10 13h4"/>'),
  code: svg('<path d="M8 7l-5 5 5 5"/><path d="M16 7l5 5-5 5"/><path d="M13 4l-2 16"/>'),
  text: svg('<path d="M6 3h9l4 4v14H6z"/><path d="M9 12h7M9 16h7M9 8h3"/>'),
  shield: svg('<path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6l8-3z"/><path d="M9 12l2 2 4-4"/>'),
  warning: svg('<path d="M12 3l10 18H2L12 3z"/><path d="M12 10v5M12 18v.5"/>'),
  zap: svg('<path d="M13 2L4 14h7l-1 8 9-12h-7l1-8z"/>'),
  clock: svg('<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>'),
  check: svg('<circle cx="12" cy="12" r="9"/><path d="M8 12l3 3 5-6"/>'),
  monitor: svg('<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>'),
  globe: svg('<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18"/>'),
  info: svg('<circle cx="12" cy="12" r="9"/><path d="M12 11v6M12 7.5v.5"/>'),
};

function fileVisual(extRaw: string): { tone: string; icon: string } {
  const ext = (extRaw || "").toLowerCase();
  if (["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "heic", "avif"].includes(ext)) {
    return { tone: "image", icon: ICONS.image };
  }
  if (["mp4", "mkv", "mov", "avi", "webm", "wmv", "flv", "m4v"].includes(ext)) {
    return { tone: "video", icon: ICONS.video };
  }
  if (["mp3", "wav", "flac", "aac", "ogg", "m4a", "opus"].includes(ext)) {
    return { tone: "audio", icon: ICONS.audio };
  }
  if (["zip", "rar", "7z", "tar", "gz", "xz", "bz2", "zst"].includes(ext)) {
    return { tone: "archive", icon: ICONS.archive };
  }
  if (
    ["rs", "ts", "tsx", "js", "jsx", "py", "go", "c", "cpp", "h", "hpp", "json", "toml", "yaml", "yml", "html", "css", "sh", "ps1", "bat", "java", "kt", "swift", "sql", "xml"].includes(ext)
  ) {
    return { tone: "code", icon: ICONS.code };
  }
  if (["txt", "md", "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "csv", "log"].includes(ext)) {
    return { tone: "text", icon: ICONS.text };
  }
  return { tone: "file", icon: ICONS.file };
}

function toast(message: string, tone: "info" | "success" | "error" = "info"): void {
  const box = $("toasts");
  const el = document.createElement("div");
  el.className = `toast ${tone}`;
  const icon = tone === "success" ? ICONS.check : tone === "error" ? ICONS.warning : ICONS.info;
  el.innerHTML = `${icon}<span>${esc(message)}</span>`;
  box.appendChild(el);
  window.setTimeout(() => {
    el.classList.add("out");
    window.setTimeout(() => el.remove(), 220);
  }, 3200);
}

async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    /* 继续走 execCommand 回退 */
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.left = "-9999px";
    ta.style.top = "0";
    document.body.appendChild(ta);
    ta.focus();
    ta.select();
    const ok = document.execCommand("copy");
    ta.remove();
    return ok;
  } catch {
    return false;
  }
}

function emptyHtml(icon: string, title: string, desc: string): string {
  return `<div class="empty"><span class="empty-icon">${icon}</span><strong>${esc(title)}</strong><p>${esc(desc)}</p></div>`;
}

function stateTone(state: TransferState): string {
  switch (state) {
    case "active":
      return "blue";
    case "completed":
      return "mint";
    case "interrupted":
      return "amber";
    case "failed":
      return "red";
    case "cancelled":
      return "muted";
  }
}

function filePath(item: { id: string; name: string }): string {
  return `/d/${encodeURIComponent(item.id)}/${encodeURIComponent(item.name)}`;
}

function absUrl(path: string): string {
  return `${location.origin}${path}`;
}

// ---------------------------------------------------------------------------
// 全局状态
// ---------------------------------------------------------------------------

let snap: Snapshot | null = null;
let wsState: "connecting" | "online" | "offline" = "connecting";
let searchQuery = "";
let logs: Transfer[] = [];
let logsTotal = 0;
let logFilter = "all";
let logLoading = false;
const LOG_PAGE = 100;
const dm = new DownloadManager();
const um = new UploadManager();
let taskSig = "";
let taskRaf = 0;
let sendRaf = 0;
let resumeTargetId = "";
let inboxSig: string | null = null;
let sendNoticeSig = "";

// ---------------------------------------------------------------------------
// 渲染：顶栏 / 首屏 / 统计
// ---------------------------------------------------------------------------

function renderConn(): void {
  const pill = $("connPill");
  pill.classList.remove("online", "offline", "connecting");
  pill.classList.add(wsState);
  $("connText").textContent =
    wsState === "online" ? "实时连接 · 已同步" : wsState === "offline" ? "连接断开 · 自动重连中" : "正在连接…";
}

function renderHeaderInfo(): void {
  if (!snap) return;
  const s = snap.server;
  $("heroName").textContent = s.name;
  $("heroSub").textContent = `v${s.version} · ${s.os} · 端口 ${s.port} · 已运行 ${formatElapsed(s.uptime_secs)}`;
  const lan = s.lan_urls[0] || location.origin;
  $("lanUrl").textContent = lan;
  $("heroCopyLan").dataset.copyUrl = lan;
  document.title = `${s.name} · LinkDrop 链传`;
  $("logPaths").textContent = `服务端将每次传输事件追加到 ${s.logs_dir}/transfers.jsonl 与 transfers.log（数据目录 ${s.data_dir}，收件箱 ${s.inbox_dir}）；下方展示服务端保留的下载与接收记录。`;
}

function statCard(tone: string, icon: string, label: string, value: string, sub: string): string {
  return `<div class="stat">
    <div class="stat-top"><span class="tile tone-${tone}">${icon}</span><span>${esc(label)}</span></div>
    <strong>${esc(value)}</strong>
    <small>${esc(sub)}</small>
  </div>`;
}

function renderStats(): void {
  if (!snap) return;
  const s = snap.stats;
  $("statCards").innerHTML = [
    statCard("mint", ICONS.folder, "内容库文件", `${s.library_count} 项`, `合计 ${formatSize(s.library_bytes)}`),
    statCard(
      "blue",
      ICONS.zap,
      "正在传输",
      `${s.active_count} 项`,
      s.active_count > 0 ? `当前速度 ${formatSpeed(s.active_speed_bps)}` : "当前空闲",
    ),
    statCard(
      "violet",
      ICONS.check,
      "累计完成",
      `${s.completed_count} 次`,
      `发送 ${s.sent_count} · 接收 ${s.received_count} · 共 ${formatSize(s.total_transferred)}`,
    ),
    statCard(
      "amber",
      ICONS.monitor,
      "在线设备",
      `${s.online_clients} 台`,
      `可续传记录 ${s.interrupted_count} 条`,
    ),
  ].join("");
}

// ---------------------------------------------------------------------------
// 渲染：发送到电脑（网页上传 → 电脑收件箱）
// ---------------------------------------------------------------------------

function uploadStatePill(t: UploadTask): string {
  switch (t.state) {
    case "waiting":
      return `<span class="pill muted">排队中</span>`;
    case "uploading":
      return `<span class="pill blue">上传中</span>`;
    case "paused":
      return `<span class="pill amber">已暂停</span>`;
    case "completed":
      return `<span class="pill mint">已送达</span>`;
    default:
      return `<span class="pill red">失败</span>`;
  }
}

function uploadCardHtml(t: UploadTask): string {
  const visual = fileVisual(t.ext || extOf(t.name));
  const active = t.state === "uploading";
  const shown = active ? t.liveSent : t.received;
  const pct = t.total === 0 ? (t.state === "completed" ? 100 : 0) : percentOf(shown, t.total);
  const eta = active && t.speed > 1 ? formatClock(Math.max(0, t.total - t.liveSent) / t.speed) : "—";
  const barClass = t.state === "waiting" ? "waiting" : t.state;
  const repick = t.needsFile || !t.file;
  let actions = "";
  if (t.state === "uploading" || t.state === "waiting") {
    actions = `<button class="btn small outline" type="button" data-act="upload-pause" data-id="${esc(t.id)}">${ICONS.pause}暂停</button>
      <button class="btn small ghost" type="button" data-act="upload-cancel" data-id="${esc(t.id)}">${ICONS.x}取消</button>`;
  } else if (t.state === "paused") {
    actions = repick
      ? `<button class="btn small primary" type="button" data-act="upload-repick" data-id="${esc(t.id)}">${ICONS.folder}重新选择文件继续</button>`
      : `<button class="btn small primary" type="button" data-act="upload-resume" data-id="${esc(t.id)}">${ICONS.play}继续上传</button>`;
    actions += `<button class="btn small ghost" type="button" data-act="upload-cancel" data-id="${esc(t.id)}">${ICONS.x}取消</button>`;
  } else if (t.state === "error") {
    actions = repick
      ? `<button class="btn small primary" type="button" data-act="upload-repick" data-id="${esc(t.id)}">${ICONS.folder}重新选择文件继续</button>`
      : `<button class="btn small primary" type="button" data-act="upload-resume" data-id="${esc(t.id)}">${ICONS.refresh}重试</button>`;
    actions += `<button class="btn small ghost" type="button" data-act="upload-cancel" data-id="${esc(t.id)}">${ICONS.trash}移除</button>`;
  } else {
    actions = `<button class="btn small ghost" type="button" data-act="upload-remove" data-id="${esc(t.id)}">${ICONS.trash}移除</button>`;
  }

  let note = "";
  if (t.state === "completed") {
    const renamed = t.savedName && t.savedName !== t.name;
    note = `<div class="task-note">已保存到电脑收件箱：<strong>${esc(t.savedName || t.name)}</strong>${renamed ? "（收件箱已有同名文件，自动改名，不会覆盖）" : ""}。</div>`;
  } else if (repick && (t.state === "paused" || t.state === "error")) {
    note = `<div class="task-note">刷新页面后浏览器无法再读取本地文件：请点击「重新选择文件继续」，选中同一个文件（${esc(t.name)} · ${formatSize(t.total)}）后即可从 ${formatSize(t.received)} 处接着传。</div>`;
  } else if (active) {
    note = `<div class="task-note">每块 2 MiB · 服务器已提交 ${formatSize(t.received)}；当前分块发送中，暂停 / 断网后可从断点续传。</div>`;
  }

  const meta = active
    ? `<span>${formatSize(t.liveSent)} / ${formatSize(t.total)}</span>`
    : `<span>${formatSize(t.received)} / ${formatSize(t.total)}</span>`;

  return `<div class="task-card ${esc(barClass)}">
    <div class="task-head">
      <div class="file-icon tone-${visual.tone}">${visual.icon}</div>
      <div class="task-title">
        <strong title="${esc(t.name)}">${esc(t.name)}</strong>
        <small>发送到电脑收件箱 · ${formatSize(t.total)}${t.uploadId ? ` · 会话 ${esc(t.uploadId)}` : ""}</small>
      </div>
      <div class="task-pills">${uploadStatePill(t)}</div>
    </div>
    <div class="bar ${esc(barClass)}" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${Math.round(pct)}"><i style="width:${pct.toFixed(1)}%"></i></div>
    <div class="task-stats">
      <span class="pct">${pct.toFixed(1)}%</span>
      <span class="num">${meta}</span>
      ${active ? `<span class="speed">${ICONS.zap} ${formatSpeed(t.speed)}</span><span class="num">剩余 ${eta}</span>` : ""}
      <span class="spacer"></span>
      <span>${t.total === 0 ? "空文件（0 字节）" : "分块 2 MiB · 最多 2 个并发"}</span>
    </div>
    ${t.error ? `<div class="task-error">${ICONS.warning} ${esc(t.error)}</div>` : ""}
    ${note}
    <div class="task-actions">${actions}</div>
  </div>`;
}

function renderSendTasks(): void {
  const tasks = um.list();
  $("sendCount").textContent = String(tasks.length);
  $("sendList").innerHTML = tasks.map(uploadCardHtml).join("");
}

function scheduleSendRender(): void {
  if (sendRaf) return;
  // 用定时器而不是 requestAnimationFrame：后台标签页 / 内嵌浏览器里 rAF 可能被挂起，
  // 上传完成或进度变化时任务列表仍需及时刷新。
  sendRaf = window.setTimeout(() => {
    sendRaf = 0;
    renderSendTasks();
  }, 40);
}

function renderSendNotice(): void {
  if (!snap) return;
  const s = snap.server;
  const sig = `${s.accept_uploads}|${s.inbox_dir}`;
  if (sig === sendNoticeSig) return;
  sendNoticeSig = sig;
  const zone = $("dropZone");
  zone.classList.toggle("disabled", !s.accept_uploads);
  zone.setAttribute("aria-disabled", s.accept_uploads ? "false" : "true");
  $("pickFilesBtn").toggleAttribute("disabled", !s.accept_uploads);
  $("sendNotice").innerHTML = s.accept_uploads
    ? `<div class="notice info">${ICONS.info}<div>收到的文件保存在电脑的收件箱目录 <code>${esc(s.inbox_dir)}</code>，独立于内容库；可以在主机 LinkDrop 的「收件箱」页签中查看、打开或删除，不会自动进入内容库。</div></div>`
    : `<div class="notice warn">${ICONS.warning}<div><strong>电脑端已关闭「接收文件（收件箱）」功能</strong>，暂时不能发送。请在主机 LinkDrop 的「设置」里重新开启后再试。</div></div>`;
}

function inboxRowHtml(it: InboxItem): string {
  const visual = fileVisual(it.ext || extOf(it.name));
  return `<div class="inbox-row">
    <div class="file-icon tone-${visual.tone}">${visual.icon}</div>
    <div class="inbox-info">
      <strong title="${esc(it.name)}">${esc(it.name)}</strong>
      <small>${formatSize(it.size)} · ${esc(formatTimeCompact(it.modified_at))}</small>
    </div>
    <span class="pill mint direction-pill">已接收</span>
  </div>`;
}

function renderInbox(): void {
  if (!snap) return;
  const inbox = snap.inbox;
  $("inboxDir").textContent = inbox.dir;
  $("inboxDir").title = `收件箱目录：${inbox.dir}`;
  $("inboxCount").textContent = String(inbox.items.length);
  const sig = inbox.items.map((it) => `${it.id}:${it.size}:${it.modified_at}`).join("|");
  if (sig === inboxSig) return;
  inboxSig = sig;
  if (inbox.items.length === 0) {
    $("inboxList").innerHTML = `<div class="inbox-empty">收件箱还是空的：在上方选择或拖入文件发送到这台电脑，送达后会出现在这里（保存在主机的收件箱目录，独立于内容库）。</div>`;
    return;
  }
  const rows = inbox.items.slice(0, 12).map(inboxRowHtml).join("");
  const foot = `<div class="inbox-foot">共 ${inbox.items.length} 个文件 · 合计 ${formatSize(inbox.total_bytes)}${inbox.items.length > 12 ? " · 仅展示最近 12 个" : ""} · 可在主机 LinkDrop 的「收件箱」页签中打开或删除</div>`;
  $("inboxList").innerHTML = rows + foot;
}

// ---------------------------------------------------------------------------
// 渲染：内容库
// ---------------------------------------------------------------------------

function renderLibNotice(): void {
  if (!snap) return;
  const box = $("libNotice");
  const parts: string[] = [];
  if (!snap.symlink_ok) {
    parts.push(
      `<div class="notice warn">${ICONS.warning}<div><strong>主机当前无法创建新的软链接</strong>（${esc(
        snap.server.symlink_note || "权限不足",
      )}）。已经通过管理员或 mklink 手工放入内容库的软链接仍可正常下载；在主机上以管理员身份运行 LinkDrop 或开启 Windows 开发者模式后即可直接添加文件。</div></div>`,
    );
  }
  const inline: string[] = [];
  if (snap.library.ignored > 0) {
    inline.push(
      `<span class="pill amber">已忽略 ${snap.library.ignored} 个非软链接条目（普通文件 / 文件夹不会被传输）</span>`,
    );
  }
  if (snap.library.broken > 0) {
    inline.push(`<span class="pill amber">${snap.library.broken} 个软链接已失效（目标被移动、删除或不是普通文件）</span>`);
  }
  if (inline.length > 0) {
    parts.push(`<div class="notice-inline">${inline.join("")}</div>`);
  }
  box.innerHTML = parts.join("");
}

function libraryCardHtml(item: LibraryItem): string {
  const visual = fileVisual(item.ext || extOf(item.name));
  const task = dm.get(item.id);
  let label = "页内下载";
  if (task) {
    if (task.state === "completed") {
      label = "重新下载";
    } else if (task.state === "downloading") {
      label = `下载中 ${percentOf(task.liveReceived, task.total).toFixed(0)}%`;
    } else if (task.state === "paused") {
      label = `继续下载 ${percentOf(task.received, task.total).toFixed(0)}%`;
    } else {
      label = "重试下载";
    }
  }
  const href = filePath(item);
  return `<article class="file-card">
    <div class="file-icon tone-${visual.tone}">${visual.icon}</div>
    <div class="file-body">
      <div class="file-name" title="${esc(item.name)}">${esc(item.name)}</div>
      <div class="file-meta">
        <span>${formatSize(item.size)}</span>
        <span>修改于 ${formatTimeCompact(item.modified_at)}</span>
        <span>加入于 ${formatTimeCompact(item.added_at)}</span>
      </div>
      <div class="file-path" title="${esc(item.target_path)}">源文件 · ${esc(item.target_path)}</div>
    </div>
    <div class="file-actions">
      <button class="btn small primary" type="button" data-act="download" data-id="${esc(item.id)}" title="页内分块下载：可暂停 / 继续，刷新后仍可从断点续传">${ICONS.download}${esc(label)}</button>
      <a class="btn small outline" href="${href}" download title="由浏览器 / 下载器直接下载，支持 HTTP Range 断点续传">${ICONS.bolt}直连下载</a>
      <button class="btn small ghost" type="button" data-act="copy-link" data-id="${esc(item.id)}" title="复制完整下载链接，可发给同一局域网内的设备">${ICONS.copy}复制链接</button>
    </div>
  </article>`;
}

function renderLibrary(): void {
  if (!snap) return;
  const grid = $("libraryGrid");
  const all = snap.library.items;
  const q = searchQuery.trim().toLowerCase();
  const items = q
    ? all.filter(
        (it) => it.name.toLowerCase().includes(q) || it.target_path.toLowerCase().includes(q),
      )
    : all;

  if (all.length === 0) {
    grid.innerHTML = emptyHtml(
      ICONS.folder,
      "内容库还是空的",
      "在主机上的 LinkDrop 原生界面点击「添加文件」，或把指向源文件的软链接手工放进内容库目录后点击刷新。只有软链接指向的普通文件才会出现在这里。",
    );
  } else if (items.length === 0) {
    grid.innerHTML = emptyHtml(ICONS.search, "没有匹配的文件", "换一个关键词试试，或清空搜索框查看内容库中的全部条目。");
  } else {
    grid.innerHTML = items.map(libraryCardHtml).join("");
  }

  const count = $("libCount");
  if (!snap) {
    count.textContent = "";
  } else if (q) {
    count.textContent = `筛选出 ${items.length} 项 / 内容库共 ${all.length} 项 · 合计 ${formatSize(snap.library.total_bytes)} · 刷新于 ${formatTimeCompact(snap.library.refreshed_at)}`;
  } else {
    count.textContent = `共 ${all.length} 项 · 合计 ${formatSize(snap.library.total_bytes)} · 刷新于 ${formatTimeCompact(snap.library.refreshed_at)}`;
  }
}

// ---------------------------------------------------------------------------
// 渲染：我的下载（页内断点续传任务）
// ---------------------------------------------------------------------------

function taskPill(t: DownloadTask): string {
  switch (t.state) {
    case "downloading":
      return `<span class="pill blue">下载中</span>`;
    case "paused":
      return `<span class="pill amber">已暂停</span>`;
    case "completed":
      return `<span class="pill mint">已完成</span>`;
    default:
      return `<span class="pill red">失败</span>`;
  }
}

function taskCardHtml(t: DownloadTask): string {
  const visual = fileVisual(t.ext || extOf(t.name));
  const pct = t.total === 0 ? (t.state === "completed" ? 100 : 0) : percentOf(t.liveReceived, t.total);
  const active = t.state === "downloading";
  const eta = active && t.speed > 1 ? formatClock(Math.max(0, t.total - t.liveReceived) / t.speed) : "—";
  const storage =
    t.storage === "opfs"
      ? `<span class="pill violet" title="已下载分块保存在浏览器源私有文件系统（OPFS），刷新页面后可以继续下载">OPFS 持久缓存</span>`
      : `<span class="pill muted" title="当前浏览器不支持 OPFS，已下载数据只保存在内存中，刷新页面会丢失">内存缓存</span>`;

  let actions = "";
  if (t.state === "downloading") {
    actions = `<button class="btn small outline" type="button" data-act="task-pause" data-id="${esc(t.itemId)}">${ICONS.pause}暂停</button>
      <button class="btn small ghost" type="button" data-act="task-cancel" data-id="${esc(t.itemId)}">${ICONS.x}取消</button>`;
  } else if (t.state === "paused") {
    actions = `<button class="btn small primary" type="button" data-act="task-resume" data-id="${esc(t.itemId)}">${ICONS.play}继续下载</button>
      <button class="btn small ghost" type="button" data-act="task-cancel" data-id="${esc(t.itemId)}">${ICONS.x}取消</button>`;
  } else if (t.state === "error") {
    actions = `<button class="btn small primary" type="button" data-act="task-resume" data-id="${esc(t.itemId)}">${ICONS.refresh}重试</button>
      <button class="btn small ghost" type="button" data-act="task-cancel" data-id="${esc(t.itemId)}">${ICONS.x}移除</button>`;
  } else {
    actions = `<button class="btn small primary" type="button" data-act="task-save" data-id="${esc(t.itemId)}">${ICONS.save}保存文件</button>
      <button class="btn small ghost" type="button" data-act="task-remove" data-id="${esc(t.itemId)}">${ICONS.trash}移除</button>`;
  }

  const errorBox = t.error
    ? `<div class="task-error">${ICONS.warning} ${esc(t.error)}${t.state === "error" ? "（点击「重试」将从已保存的断点继续；若提示文件已变化会自动从头开始）" : ""}</div>`
    : "";

  const meta = active
    ? `<span>${t.storage === "opfs" ? "已落盘" : "已缓存"} ${formatSize(t.received)} / ${formatSize(t.total)}</span>`
    : `<span>${formatSize(t.received)} / ${formatSize(t.total)}</span>`;

  const note =
    t.state === "completed"
      ? `<div class="task-note">已完成并自动尝试保存到本地。如果浏览器拦截了自动下载，请点击「保存文件」；确认保存后可点「移除」释放缓存。</div>`
      : "";

  return `<div class="task-card ${t.state}">
    <div class="task-head">
      <div class="file-icon tone-${visual.tone}">${visual.icon}</div>
      <div class="task-title">
        <strong title="${esc(t.name)}">${esc(t.name)}</strong>
        <small>${esc(t.name)} · ID ${esc(t.itemId)}</small>
      </div>
      <div class="task-pills">${taskPill(t)}${storage}</div>
    </div>
    <div class="bar ${t.state}" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${Math.round(pct)}"><i style="width:${pct.toFixed(1)}%"></i></div>
    <div class="task-stats">
      <span class="pct">${pct.toFixed(1)}%</span>
      <span class="num">${meta}</span>
      ${active ? `<span class="speed">${ICONS.zap} ${formatSpeed(t.speed)}</span><span class="num">剩余 ${eta}</span>` : ""}
      <span class="spacer"></span>
      <span>${t.total === 0 ? "空文件（0 字节）" : t.storage === "opfs" ? "分块 1 MiB · 刷新后可续传" : "分块 1 MiB · 刷新后需重下"}</span>
    </div>
    ${errorBox}
    ${note}
    <div class="task-actions">${actions}</div>
  </div>`;
}

function renderTasks(): void {
  const tasks = dm.list();
  $("taskCount").textContent = String(tasks.length);
  const box = $("taskList");
  if (tasks.length === 0) {
    box.innerHTML = emptyHtml(
      ICONS.download,
      "还没有页内下载任务",
      "在内容库点击「页内下载」即可开始分块续传：暂停、断网或刷新页面后都可以从断点继续；完成后会自动尝试保存到本地。",
    );
    return;
  }
  box.innerHTML = tasks.map(taskCardHtml).join("");
}

function scheduleTasksRender(): void {
  if (taskRaf) return;
  taskRaf = requestAnimationFrame(() => {
    taskRaf = 0;
    renderTasks();
    const sig = dm
      .list()
      .map((t) => `${t.itemId}:${t.state}`)
      .join("|");
    if (sig !== taskSig) {
      taskSig = sig;
      renderLibrary();
    }
  });
}

// ---------------------------------------------------------------------------
// 渲染：实时传输 / 在线设备
// ---------------------------------------------------------------------------

function transferCardHtml(t: Transfer): string {
  const visual = fileVisual(extOf(t.file_name));
  const pct = t.total_size > 0 ? percentOf(t.transferred, t.total_size) : 100;
  const eta =
    t.state === "active" && t.speed_bps > 1
      ? formatClock(Math.max(0, t.total_size - t.transferred) / t.speed_bps)
      : "—";
  const extra: string[] = [modeLabel(t.mode)];
  if (t.resumed_count > 0) extra.push(`已续传 ×${t.resumed_count}`);
  if (t.segments > 1) extra.push(`${t.segments} 段`);
  const action =
    t.state === "active"
      ? `<button class="btn small outline" type="button" data-act="cancel-transfer" data-id="${esc(t.id)}">${ICONS.x}取消</button>`
      : "";
  const dirPill = `<span class="pill ${t.direction === "receive" ? "mint" : "blue"} direction-pill" title="${t.direction === "receive" ? "局域网设备发送到电脑收件箱" : "内容库文件发送到客户端"}">${directionLabel(t.direction)}</span>`;
  return `<div class="transfer-card">
    <div class="transfer-head">
      <div class="file-icon tone-${visual.tone}">${visual.icon}</div>
      <div class="transfer-info">
        <strong title="${esc(t.file_name)}">${esc(t.file_name)}</strong>
        <small>${esc(t.device)} · ${esc(t.client_ip)} · ${esc(extra.join(" · "))}</small>
      </div>
      ${dirPill}
      <span class="pill ${stateTone(t.state)}">${esc(stateLabel(t.state))}</span>
      ${action}
    </div>
    <div class="bar ${t.state}"><i style="width:${pct.toFixed(1)}%"></i></div>
    <div class="transfer-stats">
      <span class="pct">${pct.toFixed(1)}%</span>
      <span>${formatSize(t.transferred)} / ${formatSize(t.total_size)}</span>
      ${t.state === "active" ? `<span class="speed">${formatSpeed(t.speed_bps)}</span><span>剩余 ${eta}</span>` : `<span>平均 ${formatSpeed(t.avg_bps)}</span>`}
      <span class="spacer"></span>
      <span>${esc(formatTimeCompact(t.updated_at))}</span>
    </div>
  </div>`;
}

function renderActive(): void {
  if (!snap) return;
  $("activeCount").textContent = String(snap.active.length);
  $("activeList").innerHTML = snap.active.length
    ? snap.active.map(transferCardHtml).join("")
    : emptyHtml(
        ICONS.download,
        "当前没有进行中的传输",
        "把内容库里的下载链接发给同一局域网的朋友，或在网页端「发送到电脑」上传文件；传输一开始就会实时显示在这里。",
      );
}

function renderClients(): void {
  if (!snap) return;
  const clients: ClientInfo[] = snap.clients;
  $("clientCount").textContent = String(clients.length);
  $("clientList").innerHTML = clients.length
    ? clients
        .map(
          (cl) => `<div class="client-row">
        <span class="client-icon">${ICONS.globe}</span>
        <div class="client-info">
          <strong title="${esc(cl.device)}">${esc(cl.device)}</strong>
          <small>${esc(cl.ip)} · 连接于 ${esc(formatTimeCompact(cl.connected_at))} · ${esc(formatRelative(cl.last_seen))}活跃</small>
        </div>
        <span class="pill mint">在线</span>
      </div>`,
        )
        .join("")
    : emptyHtml(
        ICONS.monitor,
        "还没有设备打开网页端",
        "同一局域网设备在浏览器打开本机地址后，会立刻出现在这里；连接状态由 WebSocket 实时维持。",
      );
}

// ---------------------------------------------------------------------------
// 渲染：传输日志（来自 /api/logs）
// ---------------------------------------------------------------------------

function logRowHtml(t: Transfer): string {
  const tone = stateTone(t.state);
  const pct = t.total_size > 0 ? percentOf(t.transferred, t.total_size) : 100;
  const elapsed = Math.max(0, ((t.finished_at ?? t.updated_at) - t.started_at) / 1000);
  const extra: string[] = [modeLabel(t.mode)];
  if (t.resumed_count > 0) extra.push(`续传 ×${t.resumed_count}（自 ${formatSize(t.resumed_from)}）`);
  if (t.segments > 1) extra.push(`${t.segments} 段`);
  extra.push(`用时 ${formatElapsed(elapsed)}`);
  if (t.last_error) extra.push(t.last_error);
  const action =
    t.state === "active"
      ? `<button class="btn small ghost" type="button" data-act="cancel-transfer" data-id="${esc(t.id)}" title="取消该传输">取消</button>`
      : "";
  return `<div class="log-row">
    <span class="log-time" title="${esc(formatTimeCompact(t.updated_at))}">${esc(formatTimeCompact(t.updated_at))}</span>
    <span class="log-state"><span class="pill ${tone}">${esc(stateLabel(t.state))}</span></span>
    <div class="log-file">
      <div class="log-name"><span class="pill ${t.direction === "receive" ? "mint" : "blue"} direction-pill">${directionLabel(t.direction)}</span><strong title="${esc(t.file_name)}">${esc(t.file_name)}</strong></div>
      <small title="${esc(extra.join(" · "))}">${esc(extra.join(" · "))}</small>
    </div>
    <div class="log-device">
      <span title="${esc(t.device)}">${esc(t.device)}</span>
      <small>${esc(t.client_ip)}</small>
    </div>
    <div class="log-progress">
      <strong>${pct.toFixed(1)}%</strong>
      <small>${formatSize(t.transferred)} / ${formatSize(t.total_size)}</small>
    </div>
    <div class="log-action">${action}</div>
  </div>`;
}

function renderLogs(): void {
  $("logCount").textContent = logs.length < logsTotal ? `${logs.length} / ${logsTotal}` : String(logsTotal);
  $("logList").innerHTML = logs.length
    ? logs.map(logRowHtml).join("")
    : emptyHtml(
        ICONS.clock,
        "暂无符合条件的传输日志",
        "当内容库文件被下载，或局域网设备在「发送到电脑」上传文件时，传输记录会实时出现在这里；切换上方筛选查看其他状态的记录。",
      );
  const more = $<HTMLButtonElement>("logMoreBtn");
  more.hidden = logs.length >= logsTotal || logs.length === 0;
}

async function loadLogs(reset: boolean): Promise<void> {
  if (logLoading) return;
  logLoading = true;
  try {
    const offset = reset ? 0 : logs.length;
    const res = await fetch(`/api/logs?limit=${LOG_PAGE}&offset=${offset}&state=${encodeURIComponent(logFilter)}`, {
      cache: "no-store",
    });
    if (!res.ok) return;
    const data = (await res.json()) as LogsResponse;
    logs = reset ? data.items : logs.concat(data.items);
    logsTotal = data.total;
    renderLogs();
  } catch {
    /* 网络波动时保持现有列表 */
  } finally {
    logLoading = false;
  }
}

// ---------------------------------------------------------------------------
// 快照应用与连接
// ---------------------------------------------------------------------------

function applySnapshot(next: Snapshot): void {
  snap = next;
  renderHeaderInfo();
  renderStats();
  renderSendNotice();
  renderInbox();
  renderLibNotice();
  renderLibrary();
  renderActive();
  renderClients();
}

async function pollSnapshot(): Promise<void> {
  try {
    const res = await fetch("/api/snapshot", { cache: "no-store" });
    if (res.ok) applySnapshot((await res.json()) as Snapshot);
  } catch {
    /* WebSocket 断开时的轮询回退，失败静默重试 */
  }
}

let retryDelay = 1000;

function connectWS(): void {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  let ws: WebSocket;
  try {
    ws = new WebSocket(`${proto}//${location.host}/ws`);
  } catch {
    wsState = "offline";
    renderConn();
    retryLater();
    return;
  }
  ws.onopen = () => {
    wsState = "online";
    retryDelay = 1000;
    renderConn();
    void pollSnapshot();
  };
  ws.onmessage = (ev: MessageEvent) => {
    if (typeof ev.data !== "string" || ev.data === "pong") return;
    try {
      const data = JSON.parse(ev.data) as Snapshot;
      if (data && data.server && data.stats) applySnapshot(data);
    } catch {
      /* 忽略非快照消息 */
    }
  };
  ws.onclose = () => {
    if (wsState !== "offline") {
      wsState = "offline";
      renderConn();
    }
    retryLater();
  };
  ws.onerror = () => {
    try {
      ws.close();
    } catch {
      /* ignore */
    }
  };
}

function retryLater(): void {
  const delay = retryDelay;
  retryDelay = Math.min(Math.round(retryDelay * 1.6), 6000);
  window.setTimeout(connectWS, delay);
}

// ---------------------------------------------------------------------------
// 交互
// ---------------------------------------------------------------------------

async function runStartDownload(item: LibraryItem): Promise<void> {
  try {
    await dm.startOrResume(item);
  } catch (err) {
    toast(err instanceof Error ? err.message : String(err), "error");
  }
}

async function cancelServerTransfer(id: string): Promise<void> {
  try {
    const res = await fetch(`/api/transfers/${encodeURIComponent(id)}/cancel`, { method: "POST" });
    if (res.ok) {
      toast("已取消该传输", "info");
    } else {
      toast(`取消失败（HTTP ${res.status}）`, "error");
    }
  } catch {
    toast("无法连接主机，取消请求未送达", "error");
  }
  window.setTimeout(() => {
    void pollSnapshot();
    void loadLogs(true);
  }, 300);
}

function handleAction(act: string, id: string): void {
  switch (act) {
    case "download": {
      const item = snap?.library.items.find((it) => it.id === id);
      if (!item) {
        toast("内容库中没有这个文件（可能已被移出）", "error");
        return;
      }
      void runStartDownload(item);
      break;
    }
    case "copy-link": {
      const item = snap?.library.items.find((it) => it.id === id);
      if (!item) return;
      const url = absUrl(filePath(item));
      void copyText(url).then((ok) => {
        if (ok) toast(`已复制下载链接：${item.name}`, "success");
        else toast(`复制失败，请手动复制：${url}`, "error");
      });
      break;
    }
    case "task-pause":
      dm.pause(id);
      break;
    case "task-resume":
      void dm.resume(id).catch((err: unknown) => toast(err instanceof Error ? err.message : String(err), "error"));
      break;
    case "task-cancel":
      void dm
        .cancel(id)
        .then(() => toast("已取消下载并清理本地缓存", "info"))
        .catch((err: unknown) => toast(err instanceof Error ? err.message : String(err), "error"));
      break;
    case "task-save":
      void dm
        .saveFile(id)
        .then(() => toast("已开始保存文件到本地", "success"))
        .catch((err: unknown) => toast(err instanceof Error ? err.message : String(err), "error"));
      break;
    case "task-remove":
      void dm
        .removeTask(id)
        .then(() => toast("已移除任务与本地缓存", "info"))
        .catch((err: unknown) => toast(err instanceof Error ? err.message : String(err), "error"));
      break;
    case "cancel-transfer":
      void cancelServerTransfer(id);
      break;
    case "upload-pause":
      um.pause(id);
      break;
    case "upload-resume":
      um.resume(id);
      break;
    case "upload-cancel":
      void um.cancel(id).then(() => {
        toast("已取消上传并清理服务端分块", "info");
        inboxSig = null;
        void pollSnapshot();
        void loadLogs(true);
      });
      break;
    case "upload-remove":
      um.remove(id);
      break;
    case "upload-repick": {
      resumeTargetId = id;
      const input = $<HTMLInputElement>("sendResumeInput");
      input.value = "";
      input.click();
      break;
    }
    default:
      break;
  }
}

function bindEvents(): void {
  document.addEventListener("click", (ev: MouseEvent) => {
    const target = ev.target instanceof Element ? ev.target : null;
    if (!target) return;

    const filterBtn = target.closest<HTMLElement>("[data-log-filter]");
    if (filterBtn) {
      const next = filterBtn.dataset.logFilter || "all";
      if (next !== logFilter) {
        logFilter = next;
        document.querySelectorAll<HTMLElement>("[data-log-filter]").forEach((b) => {
          b.classList.toggle("active", b === filterBtn);
        });
        logs = [];
        logsTotal = 0;
        renderLogs();
        void loadLogs(true);
      }
      return;
    }

    const actEl = target.closest<HTMLElement>("[data-act]");
    if (actEl) {
      ev.preventDefault();
      handleAction(actEl.dataset.act || "", actEl.dataset.id || "");
    }
  });

  const search = $<HTMLInputElement>("libSearch");
  search.addEventListener("input", () => {
    searchQuery = search.value;
    renderLibrary();
  });

  $("heroCopyLan").addEventListener("click", () => {
    const url = $("heroCopyLan").dataset.copyUrl || $("lanUrl").textContent || location.origin;
    void copyText(url).then((ok) => {
      if (ok) toast("已复制局域网访问地址", "success");
      else toast(`复制失败，请手动复制：${url}`, "error");
    });
  });

  $("refreshLibBtn").addEventListener("click", () => {
    void pollSnapshot().then(() => toast("已刷新内容库与运行状态", "info"));
  });

  $("logRefreshBtn").addEventListener("click", () => {
    void loadLogs(true).then(() => toast("已刷新传输日志", "info"));
  });

  $("logMoreBtn").addEventListener("click", () => {
    void loadLogs(false);
  });

  dm.onChange(() => scheduleTasksRender());
  um.onChange(() => scheduleSendRender());

  // 「发送到电脑」：选择文件 / 拖拽上传 / 刷新后续传时重新绑定本地文件
  const sendFileInput = $<HTMLInputElement>("sendFileInput");
  const sendResumeInput = $<HTMLInputElement>("sendResumeInput");
  const pickFiles = (): void => {
    if (!snap) return;
    if (!snap.server.accept_uploads) {
      toast("电脑端已关闭接收文件（收件箱）功能，请在主机设置中开启", "error");
      return;
    }
    sendFileInput.click();
  };
  sendFileInput.addEventListener("change", () => {
    const files = Array.from(sendFileInput.files || []);
    sendFileInput.value = "";
    if (files.length > 0) {
      um.addFiles(files);
      toast(`已加入 ${files.length} 个文件，开始发送到电脑`, "info");
    }
  });
  sendResumeInput.addEventListener("change", () => {
    const file = sendResumeInput.files && sendResumeInput.files[0];
    sendResumeInput.value = "";
    if (file && resumeTargetId) {
      um.attachFile(resumeTargetId, file);
      resumeTargetId = "";
    }
  });
  $("pickFilesBtn").addEventListener("click", pickFiles);

  const zone = $("dropZone");
  zone.addEventListener("click", pickFiles);
  zone.addEventListener("keydown", (ev: KeyboardEvent) => {
    if (ev.key === "Enter" || ev.key === " ") {
      ev.preventDefault();
      pickFiles();
    }
  });
  let dragDepth = 0;
  zone.addEventListener("dragenter", (ev: DragEvent) => {
    ev.preventDefault();
    dragDepth += 1;
    zone.classList.add("dragging");
  });
  zone.addEventListener("dragover", (ev: DragEvent) => {
    ev.preventDefault();
    if (ev.dataTransfer) ev.dataTransfer.dropEffect = "copy";
  });
  zone.addEventListener("dragleave", () => {
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0) zone.classList.remove("dragging");
  });
  zone.addEventListener("drop", (ev: DragEvent) => {
    ev.preventDefault();
    ev.stopPropagation();
    dragDepth = 0;
    zone.classList.remove("dragging");
    if (snap && !snap.server.accept_uploads) {
      toast("电脑端已关闭接收文件（收件箱）功能，请在主机设置中开启", "error");
      return;
    }
    const files: File[] = [];
    const dt = ev.dataTransfer;
    if (dt && dt.files && dt.files.length > 0) files.push(...Array.from(dt.files));
    if (files.length > 0) {
      um.addFiles(files);
      toast(`已加入 ${files.length} 个文件，开始发送到电脑`, "info");
    }
  });
  // 避免文件拖到拖拽区外时被浏览器直接打开
  window.addEventListener("dragover", (ev) => ev.preventDefault());
  window.addEventListener("drop", (ev) => ev.preventDefault());

  // 平滑滚动到锚点（避免部分浏览器对 hashed anchor 的默认跳转被 sticky 顶栏遮挡）
  document.querySelectorAll<HTMLAnchorElement>('a[href^="#"]').forEach((a) => {
    a.addEventListener("click", (ev) => {
      const href = a.getAttribute("href") || "";
      if (href.length <= 1) return;
      const el = document.getElementById(href.slice(1));
      if (!el) return;
      ev.preventDefault();
      el.scrollIntoView({ behavior: "smooth", block: "start" });
      history.replaceState(null, "", href);
    });
  });
}

// ---------------------------------------------------------------------------
// 启动
// ---------------------------------------------------------------------------

function init(): void {
  bindEvents();
  renderConn();
  renderTasks();
  renderSendTasks();
  void pollSnapshot();
  void loadLogs(true);
  connectWS();

  // WebSocket 断开时的轮询回退
  window.setInterval(() => {
    if (wsState !== "online") void pollSnapshot();
  }, 3000);

  // 日志自动刷新（用户未「加载更多」时）
  window.setInterval(() => {
    if (!logLoading && logs.length <= LOG_PAGE) void loadLogs(true);
  }, 2500);

  // 下载中定时刷新速度 / 剩余时间（dm 自身也会在读取分块时推送更新）
  window.setInterval(() => {
    if (dm.list().some((t) => t.state === "downloading")) renderTasks();
  }, 500);

  // 在线设备的「x 秒前活跃」等相对时间刷新
  window.setInterval(() => {
    if (snap) renderClients();
  }, 10000);
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", init);
} else {
  init();
}