// 页内断点续传下载器：
// - 分块 Range 请求（1 MiB / 块），携带 X-LinkDrop-Session 让服务端合并为同一条传输记录；
// - 优先使用 OPFS（源私有文件系统）持久保存已下载字节，刷新页面后仍可继续；
// - 浏览器不支持 OPFS 时回退到内存缓存（刷新后需重新下载）；
// - 暂停 = 中止当前请求，服务端记为「已中断 · 可续传」；继续 = 从已落盘字节继续请求。

import { extOf } from "./format";
import type { LibraryItem } from "./types";

export type TaskState = "downloading" | "paused" | "completed" | "error";
export type StorageKind = "opfs" | "memory";

export interface DownloadTask {
  session: string;
  itemId: string;
  name: string;
  ext: string;
  total: number;
  version: string;
  /** 已持久化的连续字节数（断点）。 */
  received: number;
  /** 供界面展示的实时字节数（含当前分块在途部分）。 */
  liveReceived: number;
  state: TaskState;
  error: string;
  transferId: string;
  speed: number;
  storage: StorageKind;
  updatedAt: number;
}

const CHUNK_SIZE = 1024 * 1024;
const STORAGE_KEY = "linkdrop.tasks.v2";
const OPFS_DIR = "linkdrop-parts";

export class VersionChangedError extends Error {}

// ---- 最小化的 OPFS 类型（避免依赖不同 TS 版本 / 浏览器对 FileSystemHandle 的类型差异） ----

interface WritableLike {
  seek(offset: number): Promise<void> | void;
  write(data: Uint8Array): Promise<void> | void;
  close(): Promise<void>;
}

interface FileHandleLike {
  createWritable(opts?: { keepExistingData?: boolean }): Promise<WritableLike>;
  getFile(): Promise<File>;
}

interface DirHandleLike {
  getDirectoryHandle(name: string, opts?: { create?: boolean }): Promise<DirHandleLike>;
  getFileHandle(name: string, opts?: { create?: boolean }): Promise<FileHandleLike>;
  removeEntry(name: string): Promise<void>;
}

abstract class ChunkStore {
  abstract readonly kind: StorageKind;
  abstract write(session: string, offset: number, data: Uint8Array): Promise<void>;
  /** 已写入的最大字节位置；不存在返回 -1。 */
  abstract size(session: string): Promise<number>;
  abstract blob(session: string, total: number): Promise<Blob>;
  abstract remove(session: string): Promise<void>;
}

class OpfsStore extends ChunkStore {
  readonly kind: StorageKind = "opfs";

  constructor(private readonly dir: DirHandleLike) {
    super();
  }

  private async handle(session: string, create: boolean): Promise<FileHandleLike | null> {
    try {
      return await this.dir.getFileHandle(`${session}.part`, { create });
    } catch {
      return null;
    }
  }

  async write(session: string, offset: number, data: Uint8Array): Promise<void> {
    const fh = await this.handle(session, true);
    if (!fh) throw new Error("无法打开浏览器持久缓存文件");
    const writer = await fh.createWritable({ keepExistingData: true });
    try {
      await writer.seek(offset);
      await writer.write(data);
    } finally {
      await writer.close();
    }
  }

  async size(session: string): Promise<number> {
    const fh = await this.handle(session, false);
    if (!fh) return -1;
    try {
      const file = await fh.getFile();
      return file.size;
    } catch {
      return -1;
    }
  }

  async blob(session: string, total: number): Promise<Blob> {
    const fh = await this.handle(session, false);
    if (!fh) throw new Error("本地已下载的数据已丢失，请重新下载");
    const file = await fh.getFile();
    return file.slice(0, total, "application/octet-stream");
  }

  async remove(session: string): Promise<void> {
    try {
      await this.dir.removeEntry(`${session}.part`);
    } catch {
      /* 文件不存在时忽略 */
    }
  }
}

class MemoryStore extends ChunkStore {
  readonly kind: StorageKind = "memory";
  private parts = new Map<string, { offset: number; data: Uint8Array }[]>();

  async write(session: string, offset: number, data: Uint8Array): Promise<void> {
    const list = this.parts.get(session) ?? [];
    list.push({ offset, data: data.slice() });
    this.parts.set(session, list);
  }

  async size(session: string): Promise<number> {
    const list = this.parts.get(session);
    if (!list || list.length === 0) return -1;
    let max = 0;
    for (const p of list) max = Math.max(max, p.offset + p.data.length);
    return max;
  }

  async blob(session: string): Promise<Blob> {
    const list = (this.parts.get(session) ?? []).slice().sort((a, b) => a.offset - b.offset);
    const parts: BlobPart[] = list.map((p) => p.data.slice().buffer as ArrayBuffer);
    return new Blob(parts, { type: "application/octet-stream" });
  }

  async remove(session: string): Promise<void> {
    this.parts.delete(session);
  }
}

type PersistedTask = Omit<DownloadTask, "liveReceived" | "speed">;

export class DownloadManager {
  private tasks = new Map<string, DownloadTask>();
  private controllers = new Map<string, AbortController>();
  private running = new Map<string, Promise<void>>();
  private listeners = new Set<() => void>();
  private memStore = new MemoryStore();
  private storePromise: Promise<ChunkStore> | null = null;
  private lastEmit = 0;

  constructor() {
    this.loadPersisted();
    void this.reconcileRestored();
  }

  onChange(fn: () => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  list(): DownloadTask[] {
    return [...this.tasks.values()].sort((a, b) => b.updatedAt - a.updatedAt);
  }

  get(itemId: string): DownloadTask | undefined {
    return this.tasks.get(itemId);
  }

  /** 开始新下载；如果已有未完成任务则继续它。 */
  async startOrResume(item: LibraryItem): Promise<void> {
    const existing = this.tasks.get(item.id);
    if (existing && existing.state !== "completed") {
      await this.resume(item.id);
      return;
    }
    if (existing) {
      await this.removeTask(item.id);
    }
    const prev = this.running.get(item.id);
    if (prev) await prev.catch(() => {});

    const head = await fetch(this.downloadUrl(item.id, item.name), { method: "HEAD" });
    if (!head.ok) {
      throw new Error(
        head.status === 404 ? "文件不存在，或已被移出内容库" : `无法读取文件信息（HTTP ${head.status}）`,
      );
    }
    const total = Number(head.headers.get("content-length") ?? item.size) || 0;
    const version = head.headers.get("x-linkdrop-version") || item.version || "";
    const store = await this.store();

    const session = newSessionId();
    const task: DownloadTask = {
      session,
      itemId: item.id,
      name: item.name,
      ext: item.ext || extOf(item.name),
      total,
      version,
      received: 0,
      liveReceived: 0,
      state: "paused",
      error: "",
      transferId: "",
      speed: 0,
      storage: store.kind,
      updatedAt: Date.now(),
    };
    this.tasks.set(item.id, task);
    this.persist();
    this.emit();
    await this.resume(item.id);
  }

  /** 继续一个已暂停 / 出错的下载。 */
  async resume(itemId: string): Promise<void> {
    for (let i = 0; i < 32; i += 1) {
      const p = this.running.get(itemId);
      if (!p) break;
      await p.catch(() => {});
    }
    const task = this.tasks.get(itemId);
    if (!task || task.state === "downloading" || task.state === "completed") return;
    if (this.controllers.has(itemId)) return;
    task.state = "downloading";
    task.error = "";
    task.speed = 0;
    task.updatedAt = Date.now();
    this.persist();
    this.emit();
    await this.launch(task);
  }

  /** 暂停：立即把界面切到已暂停，并中止在途请求（服务端将记为已中断 · 可续传）。 */
  pause(itemId: string): void {
    const task = this.tasks.get(itemId);
    if (!task || task.state !== "downloading") return;
    task.state = "paused";
    task.speed = 0;
    task.liveReceived = task.received;
    task.updatedAt = Date.now();
    this.persist();
    this.emit();
    this.controllers.get(itemId)?.abort();
  }

  /** 取消：中止请求、通知服务端标记取消，并删除本地分块。 */
  async cancel(itemId: string): Promise<void> {
    const task = this.tasks.get(itemId);
    if (!task) return;
    this.controllers.get(itemId)?.abort();
    const p = this.running.get(itemId);
    if (p) await p.catch(() => {});
    if (task.transferId) {
      try {
        await fetch(`/api/transfers/${encodeURIComponent(task.transferId)}/cancel`, { method: "POST" });
      } catch {
        /* 服务端不可达时仍然清理本地任务 */
      }
    }
    this.tasks.delete(itemId);
    const store = await this.store();
    await store.remove(task.session).catch(() => {});
    this.persist();
    this.emit();
  }

  /** 移除已完成任务与本地缓存（不通知服务端）。 */
  async removeTask(itemId: string): Promise<void> {
    const task = this.tasks.get(itemId);
    if (!task) return;
    this.controllers.get(itemId)?.abort();
    const p = this.running.get(itemId);
    if (p) await p.catch(() => {});
    this.tasks.delete(itemId);
    const store = await this.store();
    await store.remove(task.session).catch(() => {});
    this.persist();
    this.emit();
  }

  /** 把已完成任务保存到本地磁盘（浏览器下载）。 */
  async saveFile(itemId: string): Promise<void> {
    const task = this.tasks.get(itemId);
    if (!task || task.state !== "completed") return;
    const store = await this.store();
    // 空文件没有任何分块写入存储，直接构造一个 0 字节 Blob。
    const blob = task.total === 0 ? new Blob([], { type: "application/octet-stream" }) : await store.blob(task.session, task.total);
    triggerBrowserSave(blob, task.name);
    task.updatedAt = Date.now();
    this.emit();
  }

  // ---- 内部实现 ----

  private launch(task: DownloadTask): Promise<void> {
    let promise: Promise<void>;
    promise = this.download(task).finally(() => {
      if (this.running.get(task.itemId) === promise) this.running.delete(task.itemId);
    });
    this.running.set(task.itemId, promise);
    return promise;
  }

  private async download(task: DownloadTask): Promise<void> {
    const ctrl = new AbortController();
    this.controllers.set(task.itemId, ctrl);
    const store = await this.store();
    try {
      // 刷新后浏览器存储能力发生变化（例如从 OPFS 变成内存）：旧分块无法读取，从头开始。
      if (store.kind !== task.storage) {
        await store.remove(task.session).catch(() => {});
        task.storage = store.kind;
        task.received = 0;
        task.liveReceived = 0;
        task.updatedAt = Date.now();
        this.persist();
      }

      if (task.total === 0) {
        // 空文件：不带 Range 请求一次，让服务端产生一条完整的传输记录。
        const res = await fetch(this.fileUrl(task), {
          headers: this.headers(task),
          signal: ctrl.signal,
        });
        this.checkStatus(res);
        this.captureTransferId(task, res);
        await res.arrayBuffer();
        task.received = 0;
        task.liveReceived = 0;
      } else {
        while (task.received < task.total) {
          if (ctrl.signal.aborted) return;
          const start = task.received;
          const end = Math.min(start + CHUNK_SIZE, task.total) - 1;
          const chunkLen = end - start + 1;
          const res = await fetch(this.fileUrl(task), {
            headers: { ...this.headers(task), Range: `bytes=${start}-${end}` },
            signal: ctrl.signal,
          });
          this.checkStatus(res);
          this.captureTransferId(task, res);
          const versionHeader = res.headers.get("x-linkdrop-version");
          if (versionHeader) task.version = versionHeader;

          const reader = res.body?.getReader();
          if (!reader) throw new Error("当前浏览器不支持流式下载（ReadableStream）");
          const parts: Uint8Array[] = [];
          let got = 0;
          // 200 表示服务端返回了完整文件（例如文件版本变化时忽略 Range），只能从 0 写。
          const writeOffset = res.status === 200 ? 0 : start;
          let sampleTime = performance.now();
          let sampleBytes = 0;

          for (;;) {
            const { done, value } = await reader.read();
            if (done) break;
            if (value && value.length > 0) {
              parts.push(value);
              got += value.length;
              task.liveReceived = Math.min(task.total, writeOffset + got);
              const now = performance.now();
              const dt = (now - sampleTime) / 1000;
              if (dt >= 0.18) {
                const inst = (got - sampleBytes) / dt;
                task.speed = task.speed > 0 ? task.speed * 0.55 + inst * 0.45 : inst;
                sampleTime = now;
                sampleBytes = got;
                this.emitThrottled();
              }
            }
          }

          if (res.status === 206 && got !== chunkLen) {
            throw new Error("分块数据不完整，请重试");
          }
          if (res.status === 200 && got !== task.total) {
            throw new Error("整文件响应长度不一致，请重试");
          }

          const merged = concatParts(parts, got);
          await store.write(task.session, writeOffset, merged);

          if (res.status === 200) {
            task.received = task.total;
            task.liveReceived = task.total;
            break;
          }
          task.received = Math.min(task.total, end + 1);
          task.liveReceived = task.received;
          task.speed = 0;
          task.updatedAt = Date.now();
          this.persist();
          this.emit();
        }
      }

      if (ctrl.signal.aborted) return;
      task.received = task.total;
      task.liveReceived = task.total;
      task.speed = 0;
      task.state = "completed";
      task.error = "";
      task.updatedAt = Date.now();
      this.persist();
      this.emit();
      // 完成后自动尝试触发一次浏览器保存；若被拦截，用户可点击任务上的「保存文件」。
      void this.saveFile(task.itemId).catch(() => {});
    } catch (err) {
      const aborted =
        ctrl.signal.aborted || (err instanceof DOMException && err.name === "AbortError");
      if (aborted) {
        const cur = this.tasks.get(task.itemId);
        if (cur && cur.state === "downloading") {
          cur.state = "paused";
          cur.speed = 0;
          cur.liveReceived = cur.received;
          cur.updatedAt = Date.now();
          this.persist();
          this.emit();
        }
        return;
      }
      task.state = "error";
      task.error = err instanceof Error ? err.message : String(err);
      task.speed = 0;
      if (err instanceof VersionChangedError) {
        // 旧断点作废：换一个新会话与版本令牌，下次「继续」从头开始。
        await store.remove(task.session).catch(() => {});
        task.session = newSessionId();
        task.version = "";
        task.transferId = "";
        task.received = 0;
      }
      task.liveReceived = task.received;
      task.updatedAt = Date.now();
      this.persist();
      this.emit();
    } finally {
      if (this.controllers.get(task.itemId) === ctrl) this.controllers.delete(task.itemId);
    }
  }

  private checkStatus(res: Response): void {
    if (res.status === 409) {
      throw new VersionChangedError("文件在下载期间发生了变化，已作废旧断点，请点击继续重新下载");
    }
    if (res.status === 404) throw new Error("文件不存在，或已被移出内容库");
    if (res.status === 416) throw new Error("下载范围无效，文件可能已变化，请重新开始下载");
    if (res.status === 200 || res.status === 206) return;
    throw new Error(`服务器返回 HTTP ${res.status}`);
  }

  private captureTransferId(task: DownloadTask, res: Response): void {
    const tid = res.headers.get("x-transfer-id");
    if (tid) task.transferId = tid;
  }

  private headers(task: DownloadTask): Record<string, string> {
    const h: Record<string, string> = { "X-LinkDrop-Session": task.session };
    if (task.version) h["X-LinkDrop-Version"] = task.version;
    return h;
  }

  private fileUrl(task: DownloadTask): string {
    return this.downloadUrl(task.itemId, task.name);
  }

  private downloadUrl(itemId: string, name: string): string {
    return `/d/${encodeURIComponent(itemId)}/${encodeURIComponent(name)}`;
  }

  private store(): Promise<ChunkStore> {
    if (!this.storePromise) this.storePromise = this.initStore();
    return this.storePromise;
  }

  private async initStore(): Promise<ChunkStore> {
    try {
      const storage = navigator.storage as unknown as {
        getDirectory?: () => Promise<DirHandleLike>;
      };
      if (storage && typeof storage.getDirectory === "function") {
        const root = await storage.getDirectory();
        const dir = await root.getDirectoryHandle(OPFS_DIR, { create: true });
        return new OpfsStore(dir);
      }
    } catch {
      /* 隐私模式 / 浏览器不支持：回退到内存缓存 */
    }
    return this.memStore;
  }

  private loadPersisted(): void {
    let parsed: unknown;
    try {
      const raw = localStorage.getItem(STORAGE_KEY);
      if (!raw) return;
      parsed = JSON.parse(raw);
    } catch {
      return;
    }
    if (!Array.isArray(parsed)) return;
    for (const row of parsed) {
      const t = row as Partial<PersistedTask>;
      if (typeof t.session !== "string" || typeof t.itemId !== "string") continue;
      if (typeof t.name !== "string" || typeof t.total !== "number" || !Number.isFinite(t.total)) continue;
      // 内存缓存无法跨页面刷新保留，因此只恢复 OPFS 任务。
      if (t.storage !== "opfs") continue;
      const received = Math.max(0, Math.min(t.total, Number(t.received) || 0));
      const task: DownloadTask = {
        session: t.session,
        itemId: t.itemId,
        name: t.name,
        ext: typeof t.ext === "string" ? t.ext : extOf(t.name),
        total: t.total,
        version: typeof t.version === "string" ? t.version : "",
        received,
        liveReceived: received,
        state: t.state === "completed" ? "completed" : t.state === "error" ? "error" : "paused",
        error: typeof t.error === "string" ? t.error : "",
        transferId: typeof t.transferId === "string" ? t.transferId : "",
        speed: 0,
        storage: "opfs",
        updatedAt: typeof t.updatedAt === "number" ? t.updatedAt : Date.now(),
      };
      this.tasks.set(task.itemId, task);
    }
  }

  /** 启动时校验从 localStorage 恢复的 OPFS 任务：文件缺失则丢弃，文件偏短则按实际大小回退断点。 */
  private async reconcileRestored(): Promise<void> {
    if (this.tasks.size === 0) return;
    const store = await this.store();
    let changed = false;
    for (const task of [...this.tasks.values()]) {
      if (task.storage !== "opfs" || store.kind !== "opfs") {
        this.tasks.delete(task.itemId);
        changed = true;
        continue;
      }
      const size = await store.size(task.session);
      if (size < 0) {
        this.tasks.delete(task.itemId);
        changed = true;
        continue;
      }
      if (task.state !== "completed") {
        const usable = Math.min(size, task.received, task.total);
        if (usable !== task.received) {
          task.received = Math.max(0, usable);
          task.liveReceived = task.received;
          changed = true;
        }
      }
    }
    if (changed) {
      this.persist();
      this.emit();
    }
  }

  private persist(): void {
    try {
      const rows: PersistedTask[] = [...this.tasks.values()].slice(-80).map((t) => ({
        session: t.session,
        itemId: t.itemId,
        name: t.name,
        ext: t.ext,
        total: t.total,
        version: t.version,
        received: t.received,
        state: t.state === "downloading" ? "paused" : t.state,
        error: t.error,
        transferId: t.transferId,
        storage: t.storage,
        updatedAt: t.updatedAt,
      }));
      localStorage.setItem(STORAGE_KEY, JSON.stringify(rows));
    } catch {
      /* localStorage 不可用时仅维持内存状态 */
    }
  }

  private emitThrottled(): void {
    const now = performance.now();
    if (now - this.lastEmit >= 110) {
      this.lastEmit = now;
      this.emit();
    }
  }

  private emit(): void {
    for (const fn of this.listeners) {
      try {
        fn();
      } catch {
        /* 单个监听器异常不影响下载循环 */
      }
    }
  }
}

function newSessionId(): string {
  try {
    if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  } catch {
    /* ignore */
  }
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function concatParts(parts: Uint8Array[], totalLen: number): Uint8Array {
  if (parts.length === 1 && parts[0].length === totalLen) return parts[0];
  const out = new Uint8Array(totalLen);
  let off = 0;
  for (const p of parts) {
    if (off >= totalLen) break;
    const take = Math.min(p.length, totalLen - off);
    out.set(p.subarray(0, take), off);
    off += take;
  }
  return out;
}

function triggerBrowserSave(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.rel = "noopener";
  a.style.display = "none";
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
}