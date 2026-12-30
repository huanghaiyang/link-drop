// 网页端「发送到电脑」上传管理器：
// 每个文件切成 2 MiB 分块 PUT 到 /api/uploads/{id}/data?offset=N，
// 分块在服务端原子提交（未完成的半块会被回滚），所以暂停、断网、刷新页面后都能从断点续传。
// 刷新页面后浏览器无法自动重新读取本地文件，此时任务标记为「需重新选择文件」，
// 选中同一个文件（按文件名 + 大小校验）即可继续上传。

import { extOf, formatSize } from "./format";
import type { UploadStatus } from "./types";

const CHUNK_SIZE = 2 * 1024 * 1024;
const STORAGE_KEY = "linkdrop.uploads.v1";
const MAX_CONCURRENT = 2;

export type UploadTaskState = "waiting" | "uploading" | "paused" | "completed" | "error";

export interface UploadTask {
  id: string;
  uploadId: string;
  transferId: string;
  name: string;
  ext: string;
  total: number;
  /** 已被服务器提交（完整收到）的字节数，也是下一次续传的偏移。 */
  received: number;
  /** 当前分块已发出的字节数（仅用于展示进度）。 */
  liveSent: number;
  state: UploadTaskState;
  error: string;
  speed: number;
  /** 服务器最终保存到收件箱的文件名（重名时可能带 (2) 后缀）。 */
  savedName: string;
  /** 刷新页面后丢失了本地文件引用，需要重新选择同一个文件才能继续。 */
  needsFile: boolean;
  file?: File;
  updatedAt: number;
}

type PersistedTask = Omit<UploadTask, "file" | "liveSent" | "speed">;

type PutResult =
  | { kind: "status"; status: UploadStatus }
  | { kind: "offset"; received: number }
  | { kind: "retry"; waitMs: number }
  | { kind: "aborted" };

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

function errorMessage(status: number, data: unknown, fallback: string): string {
  const d = (data || {}) as { error?: string; message?: string };
  if (d.error === "uploads_disabled") return "电脑端已关闭「接收文件（收件箱）」功能";
  if (d.message) return d.message;
  if (status === 0) return "网络错误";
  return `${fallback}（HTTP ${status}）`;
}

async function readJson(res: Response): Promise<unknown> {
  try {
    return await res.json();
  } catch {
    return null;
  }
}

export class UploadManager {
  private tasks = new Map<string, UploadTask>();
  private order: string[] = [];
  private running = new Map<string, Promise<void>>();
  private aborters = new Map<string, () => void>();
  private listeners = new Set<() => void>();

  constructor() {
    this.restore();
    void this.reconcileRestored();
  }

  onChange(fn: () => void): void {
    this.listeners.add(fn);
  }

  list(): UploadTask[] {
    return this.order
      .map((id) => this.tasks.get(id))
      .filter((t): t is UploadTask => Boolean(t))
      .reverse();
  }

  get(id: string): UploadTask | undefined {
    return this.tasks.get(id);
  }

  // ------------------------------------------------------------ 对外操作

  addFiles(files: File[]): void {
    const now = Date.now();
    for (const file of files) {
      if (!file || file.size < 0) continue;
      const id = `up-${now.toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
      const task: UploadTask = {
        id,
        uploadId: "",
        transferId: "",
        name: file.name || "未命名文件",
        ext: extOf(file.name || ""),
        total: file.size,
        received: 0,
        liveSent: 0,
        state: "waiting",
        error: "",
        speed: 0,
        savedName: "",
        needsFile: false,
        file,
        updatedAt: now,
      };
      this.tasks.set(id, task);
      this.order.push(id);
    }
    this.notify();
    this.pump();
  }

  pause(id: string): void {
    const t = this.tasks.get(id);
    if (!t || (t.state !== "uploading" && t.state !== "waiting")) return;
    t.state = "paused";
    t.speed = 0;
    t.liveSent = t.received;
    t.updatedAt = Date.now();
    this.aborters.get(id)?.();
    this.notify();
    this.syncPausedState(id);
  }

  /** 暂停后与服务端对账：若在途分块刚好在暂停前提交完，服务端记录会停在「传输中」；
   *  等一小段时间（超过服务端空闲判定阈值）再查询一次状态，让它归为「已中断 · 可续传」并同步真实断点。 */
  private syncPausedState(id: string): void {
    const running = this.running.get(id);
    void (async () => {
      if (running) {
        try {
          await running;
        } catch {
          /* ignore */
        }
      }
      await sleep(550);
      const cur = this.tasks.get(id);
      if (!cur || !cur.uploadId || cur.state === "completed" || cur.state === "uploading") return;
      try {
        const st = await this.fetchStatus(cur);
        const nowTask = this.tasks.get(id);
        if (!st || !nowTask || nowTask.state === "completed" || nowTask.state === "uploading") return;
        this.applyStatus(nowTask, st);
      } catch {
        /* 网络波动时忽略：服务端快照采样仍会自动把空闲记录归为已中断 */
      }
    })();
  }

  resume(id: string): void {
    const t = this.tasks.get(id);
    if (!t || (t.state !== "paused" && t.state !== "error")) return;
    if (!t.file) {
      t.needsFile = true;
      t.updatedAt = Date.now();
      this.notify();
      return;
    }
    t.state = "waiting";
    t.error = "";
    t.needsFile = false;
    t.updatedAt = Date.now();
    this.notify();
    this.pump();
  }

  /** 刷新页面后：为需要续传的任务重新绑定用户选中的本地文件（校验文件名与大小）。 */
  attachFile(id: string, file: File): void {
    const t = this.tasks.get(id);
    if (!t) return;
    if (file.name !== t.name || file.size !== t.total) {
      t.state = "error";
      t.error = `请选择同一个文件：${t.name}（${formatSize(t.total)}）`;
      t.needsFile = true;
      t.updatedAt = Date.now();
      this.notify();
      return;
    }
    t.file = file;
    t.needsFile = false;
    t.error = "";
    t.state = "waiting";
    t.updatedAt = Date.now();
    this.notify();
    this.pump();
  }

  /** 取消上传：中止当前分块、通知服务端清理分块文件与传输记录，然后移除本任务。 */
  async cancel(id: string): Promise<void> {
    const t = this.tasks.get(id);
    if (!t) return;
    const uploadId = t.uploadId;
    t.state = "paused";
    t.liveSent = t.received;
    t.speed = 0;
    this.aborters.get(id)?.();
    const p = this.running.get(id);
    if (p) {
      try {
        await p;
      } catch {
        /* ignore */
      }
    }
    if (uploadId) {
      try {
        await fetch(`/api/uploads/${encodeURIComponent(uploadId)}/cancel`, { method: "POST" });
      } catch {
        /* 服务端会在重启时清理孤儿分块 */
      }
    }
    this.removeLocal(id);
  }

  /** 移除已完成 / 失败任务的本地记录（不删除电脑收件箱里的文件）。 */
  remove(id: string): void {
    const t = this.tasks.get(id);
    if (!t || this.running.has(id)) return;
    if (t.state === "uploading" || t.state === "waiting" || t.state === "paused") return;
    this.removeLocal(id);
  }

  // ------------------------------------------------------------ 内部实现

  private removeLocal(id: string): void {
    this.tasks.delete(id);
    this.order = this.order.filter((x) => x !== id);
    this.aborters.delete(id);
    this.notify();
  }

  private notify(persist = true): void {
    if (persist) this.persist();
    for (const fn of [...this.listeners]) {
      try {
        fn();
      } catch {
        /* ignore */
      }
    }
  }

  private pump(): void {
    for (const id of this.order) {
      if (this.running.size >= MAX_CONCURRENT) break;
      const t = this.tasks.get(id);
      if (!t || t.state !== "waiting" || this.running.has(id) || !t.file) continue;
      this.start(t);
    }
  }

  private start(t: UploadTask): void {
    t.state = "uploading";
    t.error = "";
    t.needsFile = false;
    t.updatedAt = Date.now();
    const p = this.runUpload(t)
      .catch(() => {
        /* runUpload 内部已处理错误 */
      })
      .finally(() => {
        this.running.delete(t.id);
        this.pump();
      });
    this.running.set(t.id, p);
    this.notify();
  }

  private async runUpload(t: UploadTask): Promise<void> {
    try {
      // 1) 续传前以服务器进度为准
      if (t.uploadId) {
        const st = await this.fetchStatus(t);
        if (!this.tasks.has(t.id) || t.state !== "uploading") return;
        if (st) {
          this.applyStatus(t, st);
          if (t.state !== "uploading") return;
        } else {
          // 服务端会话已不存在（已取消 / 已过期）：重新开始一次上传
          t.uploadId = "";
          t.transferId = "";
          t.received = 0;
          t.liveSent = 0;
        }
      }
      // 2) 首次上传：初始化会话（空文件会在这里直接完成）
      if (!t.uploadId) {
        const st = await this.initUpload(t);
        if (!this.tasks.has(t.id) || t.state !== "uploading") return;
        this.applyStatus(t, st);
        if (t.state !== "uploading") return;
      }
      // 3) 逐块上传
      while (t.state === "uploading" && t.received < t.total) {
        const start = t.received;
        const end = Math.min(start + CHUNK_SIZE, t.total);
        const blob = t.file!.slice(start, end);
        const res = await this.putChunk(t, blob, start);
        if (!this.tasks.has(t.id) || t.state !== "uploading") return;
        if (res.kind === "status") {
          this.applyStatus(t, res.status);
          if (t.state !== "uploading") return;
        } else if (res.kind === "offset") {
          t.received = res.received;
          t.liveSent = res.received;
          t.speed = 0;
          t.updatedAt = Date.now();
          this.notify();
        } else if (res.kind === "retry") {
          await sleep(res.waitMs);
        } else {
          // 被外部中止但状态仍是上传中：按错误处理
          throw new Error("上传被中断，可点击「继续」从断点续传");
        }
      }
    } catch (err) {
      if (!this.tasks.has(t.id) || t.state !== "uploading") return;
      t.state = "error";
      t.error = err instanceof Error ? err.message : String(err);
      t.speed = 0;
      t.liveSent = t.received;
      t.updatedAt = Date.now();
      this.notify();
    }
  }

  private applyStatus(t: UploadTask, st: UploadStatus): void {
    t.uploadId = st.upload_id || t.uploadId;
    t.transferId = st.transfer_id || t.transferId;
    t.savedName = st.name || t.savedName;
    t.updatedAt = Date.now();
    if (st.completed) {
      t.received = st.size;
      t.liveSent = st.size;
      t.state = "completed";
      t.error = "";
      t.speed = 0;
      t.needsFile = false;
      this.notify();
      return;
    }
    if (st.state === "cancelled") {
      t.received = Math.min(st.received, st.size);
      t.liveSent = t.received;
      t.state = "error";
      t.error = "电脑端已取消这次上传";
      t.speed = 0;
      this.notify();
      return;
    }
    t.received = Math.min(st.received, t.total);
    t.liveSent = t.received;
    this.notify();
  }

  private async initUpload(t: UploadTask): Promise<UploadStatus> {
    const res = await fetch("/api/uploads/init", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ name: t.name, size: t.total }),
    });
    const data = await readJson(res);
    if (!res.ok) throw new Error(errorMessage(res.status, data, "初始化上传失败"));
    return data as UploadStatus;
  }

  private async fetchStatus(t: UploadTask): Promise<UploadStatus | null> {
    const res = await fetch(`/api/uploads/${encodeURIComponent(t.uploadId)}`, { cache: "no-store" });
    if (res.status === 404) return null;
    const data = await readJson(res);
    if (!res.ok) throw new Error(errorMessage(res.status, data, "同步上传状态失败"));
    return data as UploadStatus;
  }

  private putChunk(t: UploadTask, blob: Blob, offset: number): Promise<PutResult> {
    return new Promise<PutResult>((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      xhr.open("PUT", `/api/uploads/${encodeURIComponent(t.uploadId)}/data?offset=${offset}`);
      xhr.setRequestHeader("Content-Type", "application/octet-stream");

      let lastTime = performance.now();
      let lastLoaded = 0;
      xhr.upload.onprogress = (ev) => {
        if (!this.tasks.has(t.id) || t.state !== "uploading") return;
        const now = performance.now();
        t.liveSent = Math.min(t.total, offset + ev.loaded);
        const dt = (now - lastTime) / 1000;
        if (dt >= 0.18) {
          const inst = Math.max(0, (ev.loaded - lastLoaded) / dt);
          t.speed = t.speed > 0 ? t.speed * 0.65 + inst * 0.35 : inst;
          lastTime = now;
          lastLoaded = ev.loaded;
          t.updatedAt = Date.now();
          this.notify(false);
        }
      };

      let settled = false;
      const finish = (fn: () => void) => {
        if (settled) return;
        settled = true;
        this.aborters.delete(t.id);
        fn();
      };
      this.aborters.set(t.id, () => {
        try {
          xhr.abort();
        } catch {
          /* ignore */
        }
        finish(() => resolve({ kind: "aborted" }));
      });
      xhr.onload = () => {
        let data: unknown = null;
        try {
          data = JSON.parse(xhr.responseText);
        } catch {
          data = null;
        }
        const d = (data || {}) as { error?: string; received?: number } & Partial<UploadStatus>;
        if (xhr.status === 200 && d.upload_id) {
          finish(() => resolve({ kind: "status", status: data as UploadStatus }));
          return;
        }
        if (xhr.status === 409 && d.error === "offset_mismatch") {
          const received = Number(d.received) || 0;
          finish(() => resolve({ kind: "offset", received }));
          return;
        }
        if (xhr.status === 409 && d.error === "busy") {
          finish(() => resolve({ kind: "retry", waitMs: 450 }));
          return;
        }
        finish(() => reject(new Error(errorMessage(xhr.status, data, "上传失败"))));
      };
      xhr.onerror = () =>
        finish(() => reject(new Error("网络错误，上传中断（可点「继续」从断点续传）")));
      xhr.onabort = () => finish(() => resolve({ kind: "aborted" }));
      xhr.ontimeout = () =>
        finish(() => reject(new Error("上传超时（可点「继续」从断点续传）")));
      xhr.send(blob);
    });
  }

  private restore(): void {
    let rows: PersistedTask[] = [];
    try {
      const raw = localStorage.getItem(STORAGE_KEY);
      if (raw) rows = JSON.parse(raw) as PersistedTask[];
    } catch {
      rows = [];
    }
    if (!Array.isArray(rows)) return;
    const now = Date.now();
    for (const row of rows) {
      if (!row || typeof row.id !== "string" || typeof row.name !== "string") continue;
      if (this.tasks.has(row.id)) continue;
      const done = row.state === "completed";
      const task: UploadTask = {
        ...row,
        ext: row.ext || extOf(row.name),
        total: Number(row.total) || 0,
        received: Number(row.received) || 0,
        liveSent: Number(row.received) || 0,
        speed: 0,
        state: done ? "completed" : row.state === "error" ? "error" : "paused",
        error: row.error || "",
        savedName: row.savedName || "",
        needsFile: done ? false : true,
        // 刷新后未完成的任务一律视为暂停，需重新选择文件才能继续
        updatedAt: Number(row.updatedAt) || now,
      };
      this.tasks.set(task.id, task);
      this.order.push(task.id);
    }
  }

  /** 启动时与服务器对账：例如关闭页面期间最后一块已经送达并完成。 */
  private async reconcileRestored(): Promise<void> {
    const pending = this.list().filter((t) => t.state !== "completed" && t.uploadId);
    let changed = false;
    for (const t of pending) {
      try {
        const st = await this.fetchStatus(t);
        if (!this.tasks.has(t.id)) continue;
        if (!st) {
          t.uploadId = "";
          t.transferId = "";
          t.received = 0;
          t.liveSent = 0;
          t.savedName = "";
          changed = true;
        } else {
          this.applyStatus(t, st);
          // 刷新后仍需重新选择文件（除非已完成）
          if (t.state !== "completed") t.needsFile = true;
          changed = true;
        }
      } catch {
        /* 网络波动：保留本地状态 */
      }
    }
    if (changed) this.notify();
  }

  private persist(): void {
    try {
      const rows: PersistedTask[] = this.order
        .map((id) => this.tasks.get(id))
        .filter((t): t is UploadTask => Boolean(t))
        .map((t) => ({
          id: t.id,
          uploadId: t.uploadId,
          transferId: t.transferId,
          name: t.name,
          ext: t.ext,
          total: t.total,
          received: t.received,
          state: t.state === "uploading" || t.state === "waiting" ? "paused" : t.state,
          error: t.error,
          savedName: t.savedName,
          needsFile: t.state !== "completed",
          updatedAt: t.updatedAt,
        }));
      localStorage.setItem(STORAGE_KEY, JSON.stringify(rows));
    } catch {
      /* 隐私模式或存储已满时忽略 */
    }
  }
}