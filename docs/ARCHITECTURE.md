# LinkDrop 链传 · 架构说明

## 1. 总览

LinkDrop 是**单进程双入口**应用：同一个 `linkdrop` 库既被桌面端 `linkdrop.exe`（CPUI 自绘界面）使用，也被控制台程序 `linkdrop-cli.exe` 使用；两者启动同一套 axum 局域网 HTTP 服务。网页端是 Vite 构建的静态单页，在编译期由 `build.rs` 生成资源表（`web/dist/**` → `include_bytes!`）嵌入二进制，运行时由 axum 直接回发，不依赖任何外部文件或 CDN。

```text
┌────────────────────────── 主机（Windows） ──────────────────────────┐
│  linkdrop.exe (CPUI GUI)        linkdrop-cli.exe --web               │
│        │  每 250ms 取快照/操作            │                          │
│        └──────────────┬──────────────────┘                          │
│                       ▼                                             │
│      AppState（Arc<Inner>）                                          │
│        ├─ library RwLock<LibraryView>   内容库缓存（1.2s TTL 自动重扫） │
│        ├─ rt Mutex<Runtime>             传输记录 + 速度采样 + 上传会话锁   │
│        ├─ clients Mutex<HashMap>        WebSocket 在线设备            │
│        ├─ config Mutex<ConfigFile>      state.json（含 accept_uploads）│
│        └─ 磁盘：library\ · inbox\ · uploads\ · logs\ · transfers.json · tmp\ │
│                       ▲                                             │
│         axum 0.8 Router（0.0.0.0:8787，占用自动顺延）                 │
│           ├─ /api/snapshot /api/logs /api/library /api/health       │
│           ├─ POST /api/transfers/{id}/cancel                        │
│           ├─ GET/HEAD /d/{id}[/{*name}]   Range 断点续传（发送）       │
│           ├─ POST /api/uploads/init · GET /api/uploads/{id}          │
│           ├─ PUT /api/uploads/{id}/data?offset=N · POST .../cancel    │
│           ├─ GET /ws                      每 500ms 推 Snapshot       │
│           └─ fallback                     内嵌 Vite 静态资源 / SPA     │
└─────────────────────────────────────────────────────────────────────┘
        ▲ HTTP / WebSocket（局域网）
        │
  手机 / 平板 / 其它电脑的浏览器：内嵌网页端（内容库 · 页内续传 · 发送到电脑 · 实时传输 · 日志）
  以及 curl / 下载器等直连客户端：/d/{id}/{name} + Range
```

## 2. 模块职责

| 模块 | 职责 |
| --- | --- |
| `src/model.rs` | 全部可序列化数据模型：`LibraryItem`、`LibraryView`、`InboxItem` / `InboxView`、`Transfer` / `TransferState`（含 `direction`）、`ClientInfo`、`ServerInfo`、`Stats`、`Snapshot`、`TransferEvent`、`UploadStatus`。字段即协议。 |
| `src/util.rs` | FNV-1a 64 位条目 ID（取条目名）、扩展名 / MIME、大小 / 速度 / 时间中文格式化、`device_label`（UA → 设备标签）、`normalize_ip`（IPv4-mapped IPv6 归一为 IPv4）、`lan_ipv4`（枚举本机非回环网卡地址）、`resolve_data_dir`、`display_path`、`sanitize_upload_name`（上传文件名清洗）、`unique_file_name`（重名 → `名称 (2).ext`）。 |
| `src/symlink.rs` | Windows 上通过 `CreateSymbolicLinkW` 创建文件软链接（允许未提升时先尝试，失败映射为 `SymlinkError::Privilege`）；`probe()` 在临时文件上真实试建一次软链接以自检权限；`is_symlink()` 基于 `symlink_metadata`。 |
| `src/library.rs` | 内容库唯一真相来源：`scan` 只接受软链接且目标为普通文件的条目；普通文件 / 文件夹计入 `ignored`，悬空或指向非普通文件的链接计入 `broken`；`add_file` 创建软链接、同名自动改为 `名称 (2).ext`、拒绝文件夹；`remove_item` 只删软链接。 |
| `src/state.rs` | 运行时状态机与持久化核心：`AppState` 构造、内容库缓存与 TTL、`begin_segment` / `finish_segment`（会话合并、断点识别、续传计数、版本校验）、上传状态机（`upload_init` / `upload_status` / `upload_begin_chunk` / `upload_finish_chunk` / `upload_abort_chunk` / `upload_cancel` / `cleanup_orphan_uploads`）、`inbox_view` / `remove_inbox_item`、`tick_live`（活动传输速度采样）、`mark_cancelled`、`transfers_all`、客户端注册与快照组装、`transfers.json` 加载 / 原子保存、`transfers.jsonl` + `transfers.log` 事件追加。 |
| `src/server.rs` | 路由、Range 解析与 416、`download_handler`（每请求重扫内容库、HEAD 不记录、`If-Range`、分块流、`SegmentGuard` 记账）、上传处理器（`/api/uploads/*`，流式写 `.part` + `UploadGuard` 中止回滚）、WebSocket 推送、内嵌静态资源回发与 SPA 回退。 |
| `src/web.rs` | `include!` `build.rs` 生成的 `EMBEDDED_ASSETS` 表，提供 `lookup` / 统计。 |
| `src/ui.rs` | CPUI 0.4.3 原生界面：主题、6 个页签（含「收件箱」）、文件选择框、复制 / 打开链接与目录、确认删除弹层、接收开关、日志读取与筛选。 |
| `src/main.rs` | 桌面端入口：参数解析、数据目录与 `TEMP/TMP` 重定向、tokio 多线程运行时（3 worker）、启动 HTTP、`cpui::run`。 |
| `src/bin/linkdrop-cli.rs` | 控制台入口：`--web` 无界面服务；`--add` / `--list` / `--remove` 管理内容库；均支持 `--data-dir` / `--port`。 |
| `web/src/main.ts` | 网页端控制器：WebSocket + 轮询回退、各板块渲染、事件委托、日志分页 / 筛选、toast。 |
| `web/src/downloader.ts` | 页内分块续传下载器（OPFS / 内存回退、会话、暂停 / 取消 / 保存、localStorage 恢复、启动校准）。 |
| `web/src/format.ts` · `types.ts` · `style.css` | 与 Rust 一致的展示格式、与 serde 字段一一对应的 TS 类型、整套深色响应式样式。 |
| `build.rs` | 扫描 `web/dist` 生成内嵌表；嵌入 Windows 图标与版本信息（`winresource`）；`rerun-if-changed`。 |

## 3. 关键数据流

### 3.1 放入内容库

```text
用户选择文件（GUI 文件框 / CLI --add）
  → library::add_file：metadata 必须 is_file → canonicalize
  → 在 library\ 下选唯一名字（重名 → "名称 (2).ext"）
  → symlink::create_file_symlink(link, target)   ← 需要管理员或开发者模式
  → 下一次 scan 返回 { id = fnv64(link_name), name, size, modified_at, added_at,
                       target_path, version = "{size}-{modified_at}", ext }
```

### 3.2 下载一次文件（核心路径）

```text
GET /d/{id}/{name}   （可选 Range / If-Range / X-LinkDrop-Session / X-LinkDrop-Version）
  1. 校验 id 形态（16 位 hex） → 否则 404
  2. find_item_fresh(id)：重新 scan 内容库目录，当前仍为软链接且目标为普通文件才继续 → 否则 404
  3. 打开目标文件，读取 metadata → total、version = "{size}-{modified_at}"、ETag
  4. If-Range 与当前版本不一致 → 忽略 Range 返回 200 全量
     Range 语法错误 / 越界 / 多段 → 416（Content-Range: bytes */total）
  5. 解析会话头与版本头、UA → device、客户端 IP、mode（web / browser / api）
  6. HEAD：直接返回头（Content-Length / ETag / Accept-Ranges / x-linkdrop-version），不产生记录
  7. GET：state.begin_segment(...) → 生成或复用 Transfer，返回 { transfer_id, generation, sent }
       版本不一致 → 409 version_mismatch
  8. 组装响应头（Content-Type / Content-Length / Content-Range / Content-Disposition /
     ETag / Cache-Control: no-store / x-linkdrop-version / x-transfer-id）
  9. 需要时 seek(start)，构造 StreamState { file, remaining: len, guard } 与 unfold 流：
        每次 poll 最多读 128 KiB，sent += n，remaining -= n；
        remaining == 0 时立即 guard.mark_completed()（不等下一次 poll）
        读文件提前结束 / 出错 → guard.fail(原因)
        len == 0 的空文件在构造时就 mark_completed()
 10. 响应体被读完 / 客户端断开 / 取消 → SegmentGuard::drop → state.finish_segment(...)
        completed && (transferred + 未落账字节) >= total_size → Completed
        completed 但 total 未满（分块会话）→ Interrupted（等待下一段 Range 继续）
        未完成且无 error → Interrupted（客户端暂停 / 断网）→ 可续传
        error 存在 → Failed（记录 last_error）
        已被取消 / generation 过期（被新分段顶替）的守卫不回写
```

### 3.3 页内断点续传（网页端）

1. 用户在内容库卡片点「页内下载」→ `DownloadManager.startOrResume(item)`：
   - 先 `HEAD /d/{id}/{name}` 取 `content-length` 与 `x-linkdrop-version`（不产生记录）；
   - 生成新 `session = crypto.randomUUID()`，创建任务（`localStorage["linkdrop.tasks.v2"]` 仅保存 OPFS 任务，`.part` 文件在 OPFS 目录 `linkdrop-parts/`）。
2. `download()` 循环，每块 `CHUNK_SIZE = 1 MiB`：
   - `Range: bytes=start-end` + `X-LinkDrop-Session` + `X-LinkDrop-Version`；
   - 流式读取，0.18s 窗口 EMA 估算速度，`emitThrottled(110ms)` 刷新界面；
   - **整块收齐后**才一次性 `OPFS write({ keepExistingData: true })` 到 `seek(start)`，然后 `received = end + 1`、`persist()`、`emit()`。因此断点永远对齐块边界，不会把半块脏数据当进度。
   - 409：抛 `VersionChangedError` → 作废旧断点、换新会话，提示用户重试（重试从头开始）；404 / 416 / 非 200/206 → 进入 `error` 状态，保留已落盘断点。
   - 服务端若忽略 Range 返回 200（例如版本变化），从偏移 0 写入并一次完成。
3. 暂停：`pause()` 立即把界面切为「已暂停」并 `abort()` 在途 fetch；服务端检测到连接断开 → `Interrupted`。继续：`resume()` 用同一 session 从 `received` 发起下一块 Range，服务端 `begin_segment` 找到同一记录 → `resumed_count += 1`、状态回到 `Active`。
4. 完成：状态置 `completed`，自动 `saveFile()` 触发浏览器保存（blob URL + `<a download>`）；若被拦截，用户可点击任务卡上的「保存文件」。
5. 刷新页面：启动时读取 `localStorage`，再用 OPFS 实际文件大小校准 `received`（文件缺失丢弃任务；文件偏短回退断点）；非 OPFS 任务直接丢弃（内存缓存无法跨刷新）。
6. 取消：abort → 等待任务结束 → 若已知 `transfer_id` 调 `POST /api/transfers/{id}/cancel` → 删除本地任务与 OPFS 分块。

### 3.4 直连 / 下载器续传

浏览器或下载器对 `/d/{id}/{name}` 直接发 Range。无 `X-LinkDrop-Session` 时，`begin_segment` 会在历史上查找满足以下**全部**条件的记录并复用：

- `session IS NULL`（同一会话不行）
- `item_id`、`total_size`、`version` 相同
- `client_ip` 相同
- `state` 为可续传（`interrupted` / `failed`）
- `transferred == 本次 start`
- 最近更新时间在 7 天内

命中则 `resumed_count += 1`、`resumed_from = start`、状态切回 `Active`；否则新建记录（`initial_offset = start`，表示从残余处接续下载）。这样即使浏览器用普通 Range 续传（或下载器重启后继续），进度条也不会从 0 重新开始。

### 3.5 网页发送到电脑（上传到收件箱）

```text
局域网设备网页端「发送到电脑」（UploadManager，2 MiB 分块，最多 2 个并发）
  1. POST /api/uploads/init { name, size }
       → upload_init：清洗文件名、检查 accept_uploads 开关与大小上限（256 GiB）
         生成 upload_id = up-...、新建接收方向 Transfer（direction=receive, mode=upload）
         写 uploads\<id>.json（UploadMeta, received = 0）
         size == 0 → 直接以最终名落盘 inbox\ 并置 Completed
  2. PUT /api/uploads/{id}/data?offset=N   （Content-Length 1 B..16 MiB）
       → 403 uploads_disabled（开关已关） / 404 / 409 finished
       → upload_begin_chunk：状态锁内 reconcile（.part 截回 meta.received）
          偏移不一致 → 409 { error: offset_mismatch, received }
          同上传并发 → 409 busy
          上次为 Interrupted/Failed 且 offset > 0 → resumed_count++、写 resume 事件
       → 响应体流式写入 uploads\<id>.part（Seek 到 offset），sent 原子累计
       → UploadGuard::drop：连接中途断开 / 出错且本块未完整收到
          → upload_abort_chunk：.part 截回本块起点，Transfer 置 Interrupted/Failed
       → 块完整收完 → upload_finish_chunk
          未收完：meta.received += 块长、Transfer 保持 Active、速度清零，继续等下一块
                  （若客户端在分块边界暂停 / 关页 / 断网：GET 状态空闲 ≥ 0.4s 或快照采样空闲 ≥ 2.5s
                   时自动归为 Interrupted 并写 interrupted 事件；下一次 PUT 按续传计数）
          收完：.part 原子改名为 inbox\<唯一名称>（重名 → 名称 (2).ext），删 .json
                Transfer 置 Completed，追加 complete 事件
  3. GET /api/uploads/{id}  刷新 / 重选文件后对账（已结束读 Transfer，否则读 meta 并归并空闲 Active）
  4. POST /api/uploads/{id}/cancel  删除 .json/.part，记录置 Cancelled
```

- 收件箱目录（`inbox\`）与内容库目录（`library\`）完全分离：上传**只写** `inbox\`，不会创建软链接，也不会触碰内容库已有文件。
- 启动时 `cleanup_orphan_uploads` 清理 `uploads\` 下没有对应可续传 / 进行中接收记录（`item_id == upload_id`）的残留 `.json` / `.part`。
- 主机可在桌面端「设置」关闭接收（`accept_uploads = false`），之后 `init` 返回 403，网页端显示提示并禁用发送。

### 3.6 实时快照与在线设备

- 桌面端每 250 ms 调 `state.snapshot()`；网页端由 WebSocket 每 500 ms 收到同一份 JSON。
- `snapshot()` 组装：`server`（名称、版本、端口、`lan_urls`、运行时长、软链接自检、各目录、`accept_uploads`、`inbox_dir`）、`library`（TTL 缓存的扫描结果，过期自动重扫）、`inbox`（`scan_inbox` 扫描收件箱普通文件，按修改时间倒序）、`active`（进行中的传输，按开始时间倒序）、`history`（最近 200 条非活动记录，按更新时间倒序）、`clients`（按连接时间倒序；超过 60 秒未活跃的连接会被清理）、`stats`（活动数 / 活动总速度 / 累计完成 / 发送完成数 / 接收完成数 / 可续传数 / 累计字节 / 在线数 / 内容库数与字节 / 收件箱文件数与字节）、`symlink_ok`、`generated_at`。
- WebSocket 每个连接独立 `tokio::interval(500ms)`：注册 `ClientInfo`（IP、UA、设备、连接时间），每 tick `touch_client` 并发送一次完整快照；收到文本 `ping` 回 `pong`；连接关闭时 `remove_client`。`stats.online_clients` / `clients` 即来源。
- 网页端断线后按 1s→1.6s→…→6s 退避重连，并在非在线状态每 3s 轮询 `/api/snapshot` 兜底。

### 3.7 速度采样与结算（`tick_live`）

对每条 `Active` 传输保存上一次的 `(transferred, 时间)` 采样对：每次 tick 用增量 / 时间差得到瞬时速度（平滑后写入 `speed_bps`）；结束时 `finish_segment` 清空速度并按 `transferred / 实际耗时` 计算 `avg_bps`。空闲传输速度清零。

## 4. 状态机

```text
              begin_segment (新记录 / 复用记录)
        ┌───────────────────────────────────────────┐
        ▼                                           │
   ┌─────────┐   finish: 已满 total      ┌───────────┐
   │ Active  │ ───────────────────────▶ │ Completed │（终态；同会话再下载从 0 开始会复用为新分段）
   └─────────┘                           └───────────┘
     │   │
     │   ├─ finish: 未满（断开 / 暂停 / 分段完成） ─▶ Interrupted（可续传）
     │   ├─ finish: 读源文件出错 ────────────────────▶ Failed（可续传，保留 last_error）
     │   └─ mark_cancelled ───────────────────────────▶ Cancelled（终态；之后的流无法回写）
     │
     └─ 同会话 / 同 IP+条目+偏移 的下一次 Range（版本一致）→ Active
```

- 记录数上限 `MAX_TRANSFERS = 500`：超出时从最旧的非活动记录开始裁剪；`transfers.json` 写入采用临时文件 + 原子替换，避免半截 JSON。
- 进程退出后重新加载时，`Active` 记录统一归一为 `Interrupted`，所以“上次没下完”的文件重启后依然可续传。

接收方向（`direction = "receive"`）的上传复用同一 `Transfer` 状态机，并叠加 `uploads\<id>.json` + `.part` 暂存：

```text
POST /api/uploads/init
   └─▶ Active（Transfer + UploadMeta.received = 0）
          │  PUT 分块完整提交（未收完）→ 保持 Active，received 前进
          │  连接断开 / 暂停 / 写盘失败 → upload_abort_chunk → Interrupted（或 Failed），.part 截回已提交偏移
          │  同会话 PUT（offset == received）→ 续传：Active，resumed_count++
          │  最后一块提交完成 → .part 改名入 inbox\ → Completed
          └─ POST /api/uploads/{id}/cancel（或 /api/transfers/{id}/cancel）→ Cancelled，清理 .part/.json
```

## 5. 并发与一致性

- `AppState = Arc<Inner>`，`rt: Mutex<Runtime>` 保护 `transfers` 向量、`seq` 计数、速度采样表与每个上传的「正在写」标记；单个临界区只做内存操作，不持有 I/O。
- 上传分块：`upload_begin_chunk` 在 `rt` 锁内判定偏移 / 并发 / 续传并占位；写盘期间不持锁，`upload_finish_chunk` 原子提交偏移，`upload_abort_chunk` 回滚 `.part`；同一上传同一时刻只允许一个分块在写（其它请求得到 `409 busy`）。
- 流式下载的字节计数通过 `Arc<AtomicU64>`（`sent`）在 tokio 读任务与 `SegmentGuard::drop` 之间传递；`generation` 用于防止被新分段或取消后的旧守卫回写状态。
- 收件箱读取（`scan_inbox`）直接扫描目录普通文件，上传完成时的改名是同一卷内的原子 `rename`，因此快照里不会看到写了一半的收件箱文件。
- `library` 缓存用 `RwLock<LibraryView>` + 1.2s TTL；下载入口与取消 / 移除等关键操作强制重扫（`refresh_library` / `find_item_fresh`）。
- 日志追加使用 `OpenOptions::append(true)` 每事件打开写一行，`transfers.jsonl` 一事件一行完整 JSON，不依赖内存缓冲，进程异常退出也不会丢已写事件。

## 6. 安全模型

- **白名单即目录结构**：没有“按路径下载”的接口，只有内容库条目 ID；每次请求重扫确认仍是软链接、目标是普通文件（防“扫描后被替换成普通文件”的替换攻击）。
- **路径穿越**：`/d/{id}/{*name}` 的 `name` 只用于 Content-Disposition，不参与文件定位；未知 `/d/...`、`/api/...` 返回 404 JSON。
- **不写源文件**：没有上传到内容库的接口，静态资源 fallback 只支持 GET/HEAD；移除只删软链接。
- **上传只进收件箱**：`/api/uploads/*` 不接受路径参数，文件名经 `sanitize_upload_name` 清洗（去路径段、非法字符、保留设备名），写入位置固定为 `data\uploads\<up-id>.part` 与 `data\inbox\<唯一名称>`；不会创建软链接，也不会修改内容库里的任何文件。主机可通过 `accept_uploads` 关闭接收（返回 403）。
- **收件箱删除仅限主机**：`AppState::remove_inbox_item` 只在桌面端「收件箱」页签调用，按 `scan_inbox` 得到的 ID 匹配后删除 `inbox\` 内普通文件，越权 / 未知 ID 被拒绝；网页端没有删除收件箱文件的接口。
- **响应头**：`Cache-Control: no-store`、`X-Content-Type-Options: nosniff`；不做跨域开放（同源网页端直接调用）。
- **无鉴权**：面向可信局域网，文档中明确提示不要暴露到公网。

## 7. 线程与生命周期

- 桌面端：主线程运行 CPUI 事件循环；tokio 运行时（3 worker）承载 axum 服务。界面完全由自驱动刷新：`App::ui` 每帧先 `tick_live()` 更新活动传输速度再取快照，并在结尾 `request_repaint_after(250ms)` 预约下一帧；`waker_slot` 保存 `ui.waker()` 供后续后台事件唤醒使用；退出时 `rt.shutdown_timeout(600ms)`。
- 无界面服务（`--web`）：2 worker 运行时 + `ctrl_c` 信号，退出前 `shutdown_timeout(500ms)`。
- 进程级 `TEMP/TMP` 重定向到 `<数据目录>\tmp`，避免任何第三方库把临时文件写到 C 盘。