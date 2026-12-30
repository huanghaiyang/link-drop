# LinkDrop 链传 · 协议与接口

服务默认监听 `0.0.0.0:8787`（被占用时在 `+1..+20` 内顺延，仍失败则退回系统分配端口；实际端口见启动输出、桌面端界面、`state.json` 或 `/api/health`）。所有 JSON 字段为 `snake_case`，时间戳均为 **Unix 毫秒（i64）**，大小单位为字节。

## 1. 路由总表

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/snapshot` | 当前完整快照（与 WebSocket 推送内容相同） |
| GET | `/api/library` | 强制重新扫描内容库并返回 `LibraryView` |
| GET | `/api/logs?limit=&offset=&state=` | 传输记录（传输日志）分页查询 |
| GET | `/api/health` | `{ ok, name, version, port }` |
| POST | `/api/transfers/{id}/cancel` | 取消一条进行中的传输（接收方向也可取消可续传的上传） |
| POST | `/api/uploads/init` | 初始化一次「发送到电脑」上传，返回 `UploadStatus` |
| GET | `/api/uploads/{id}` | 查询上传会话状态 / 已提交字节（刷新后续传用） |
| PUT | `/api/uploads/{id}/data?offset=N` | 上传一个分块（请求体为原始字节，必须带 `Content-Length`） |
| POST | `/api/uploads/{id}/cancel` | 取消一次上传并清理未完成分块 |
| GET / HEAD | `/d/{id}` 与 `/d/{id}/{*name}` | 下载内容库条目（Range / 断点续传） |
| GET | `/ws` | WebSocket：每 500 ms 推送 `Snapshot` |
| GET / HEAD | 其它无扩展名路径 | 回退到内嵌 `index.html`（SPA） |
| GET / HEAD | 其它内嵌资源（`/assets/*`、`/favicon.svg` 等） | Vite 构建产物 |
| 其它 | `/api/*`、`/d/*`、无扩展名未知路径之外的未知路径 | `404 {"error":"not_found","message":"接口不存在"}`；非 GET/HEAD 的静态路径返回 405 |

错误统一为：

```json
{ "error": "not_found", "message": "文件不存在，或已被移出内容库" }
```

## 2. 数据对象

### LibraryItem

```json
{
  "id": "3f9a0c1d2e4b5a6c",
  "name": "报告.pdf",
  "size": 1048576,
  "modified_at": 1798540000000,
  "added_at": 1798540100000,
  "target_path": "D:\\文档\\报告.pdf",
  "version": "1048576-1798540000000",
  "ext": "pdf"
}
```

- `id`：软链接文件名（内容库内名称）的 FNV-1a 64 位小写十六进制（16 字符）。改名即换 ID。
- `version`：`{size}-{modified_at}`，作为断点续传的一致性令牌。
- `target_path`：源文件规范化后的可读路径；`added_at` 为软链接自身时间。

### LibraryView

```json
{ "items": [LibraryItem], "total_bytes": 0, "ignored": 0, "broken": 0, "refreshed_at": 1798540100000 }
```

`ignored`：内容库目录里非软链接的条目数（普通文件、文件夹等）；`broken`：软链接但悬空或目标非普通文件的条目数。

### InboxItem / InboxView

```json
{
  "dir": "D:\\sgames\\linkdrop\\data\\inbox",
  "items": [
    { "id": "8c1f0a5b7d2e9f34", "name": "IMG_2041.jpg", "size": 3145728, "modified_at": 1798540100000, "ext": "jpg" }
  ],
  "total_bytes": 3145728,
  "refreshed_at": 1798540100500
}
```

- 收件箱（`<数据目录>\inbox\`）只列出普通文件，按 `modified_at` 倒序；`id` 为文件名的 FNV-1a 64 位十六进制，用于桌面端「收件箱」页签的删除操作。
- 收件箱独立于内容库：接收到的文件不会出现在内容库，也不会被网页端修改或删除。

### Transfer

```json
{
  "id": "tr-1a2b3c4d5e6f-0001",
  "item_id": "3f9a0c1d2e4b5a6c",
  "file_name": "报告.pdf",
  "total_size": 5000000,
  "transferred": 2097152,
  "state": "interrupted",
  "client_ip": "192.168.1.20",
  "device": "Chrome · Windows",
  "user_agent": "Mozilla/5.0 ...",
  "session": "0d5f...-uuid",
  "started_at": 1798540000000,
  "updated_at": 1798540012000,
  "finished_at": null,
  "speed_bps": 0.0,
  "avg_bps": 174762.6,
  "segments": 2,
  "resumed_from": 2097152,
  "resumed_count": 1,
  "initial_offset": 0,
  "last_error": null,
  "mode": "web",
  "version": "5000000-1798539999000",
  "direction": "send"
}
```

| 字段 | 说明 |
| --- | --- |
| `state` | `active`（传输中）· `completed`（已完成）· `interrupted`（已中断 · 可续传）· `failed`（失败，仍可续传）· `cancelled`（已取消） |
| `direction` | `send`（内容库 → 客户端，旧记录缺省即此值）· `receive`（网页端上传 → 电脑收件箱） |
| `mode` | `web`（带 `X-LinkDrop-Session` 的页内分块续传）· `upload`（网页端「发送到电脑」分块上传）· `browser`（UA 以 `Mozilla` 开头的直连）· `api`（其它客户端，如 curl） |
| `session` | 页内下载会话 ID / 上传会话 ID（`up-...`）；直连为 `null` |
| `item_id` | 发送方向为内容库条目 ID；接收方向为上传会话 ID（`up-...`） |
| `segments` | 合并进本记录的 HTTP 分段次数 |
| `resumed_from` / `resumed_count` | 最近一次续传的起点偏移 / 累计续传次数 |
| `initial_offset` | 首次请求的起点（非 0 表示从残余处接续） |
| `speed_bps` / `avg_bps` | 当前速度 / 平均速度（字节每秒） |
| `last_error` | 失败原因（`failed` 时） |

### ClientInfo / ServerInfo / Stats / Snapshot

```json
{
  "server": {
    "name": "LinkDrop 链传",
    "version": "1.1.0",
    "port": 8787,
    "lan_urls": ["http://192.168.1.115:8787"],
    "started_at": 1798539990000,
    "uptime_secs": 128,
    "symlink_ok": true,
    "symlink_note": "可以创建软链接",
    "library_dir": "D:\\sgames\\linkdrop\\data\\library",
    "logs_dir": "D:\\sgames\\linkdrop\\data\\logs",
    "data_dir": "D:\\sgames\\linkdrop\\data",
    "accept_uploads": true,
    "inbox_dir": "D:\\sgames\\linkdrop\\data\\inbox",
    "os": "windows"
  },
  "library": { "items": [], "total_bytes": 0, "ignored": 0, "broken": 0, "refreshed_at": 0 },
  "inbox": { "dir": "D:\\sgames\\linkdrop\\data\\inbox", "items": [], "total_bytes": 0, "refreshed_at": 0 },
  "active": [],
  "history": [],
  "clients": [
    { "id": "c-...", "ip": "192.168.1.20", "device": "Chrome · Windows", "user_agent": "Mozilla/5.0 ...", "connected_at": 1798540000000, "last_seen": 1798540005000 }
  ],
  "stats": {
    "active_count": 0, "active_speed_bps": 0.0, "completed_count": 0, "interrupted_count": 0,
    "total_transferred": 0, "online_clients": 1, "library_count": 0, "library_bytes": 0,
    "sent_count": 0, "received_count": 0, "inbox_count": 0, "inbox_bytes": 0
  },
  "symlink_ok": true,
  "generated_at": 1798540000500
}
```

- `active`：活动传输（按 `started_at` 倒序）；`history`：最近 200 条非活动记录（按 `updated_at` 倒序）。
- `stats.completed_count` 为历史（持久化的最多 500 条）中 `completed` 的条数（发送 + 接收）；`sent_count` / `received_count` 分别为发送 / 接收方向的完成次数；`interrupted_count` 为可续传（`interrupted` + `failed`）条数；`total_transferred` 为历史各记录 `transferred` 之和；`inbox_count` / `inbox_bytes` 为收件箱文件数与总字节。
- `lan_urls` 在快照中不含回环地址（没有局域网地址时才回退 `http://127.0.0.1:<port>`）。

## 3. 查询接口

### GET /api/logs

| 参数 | 默认 | 说明 |
| --- | --- | --- |
| `limit` | 100 | 1..500，超出被钳制 |
| `offset` | 0 | 超出总数时等于总数 |
| `state` | `all` | `all` / `active` / `completed` / `interrupted` / `failed` / `cancelled` / `resumable`；`resumable` = `interrupted` ∪ `failed` |

返回：

```json
{ "total": 12, "offset": 0, "limit": 100, "items": [Transfer] }
```

记录按最新在前排列（与「传输日志」展示顺序一致）。

### POST /api/transfers/{id}/cancel

- 成功：`200 {"ok": true, "transfer": Transfer}`。若传输处于 `active`：立即结算已发送字节、状态改为 `cancelled`、写 `finished_at` / `avg_bps`、从活动表移除；该传输的流随后结束时的 `Drop` 回调找不到活动分段（generation 失效），因此**不会覆盖** `cancelled` 状态。追加一条 `cancel` 日志事件。对已处于终态的记录重复调用直接返回当前记录（幂等）。
- 传输不存在：`404 {"error":"not_found","message":"..."}`。
- 取消不删除历史记录，记录仍会出现在「已取消」筛选中。
- 接收方向（`direction = "receive"`）的传输：进行中或可续传（`interrupted` / `failed`）状态都可取消，并删除 `uploads/` 下对应的 `.json` 元数据与 `.part` 分块文件；已完成并落入收件箱的文件不受影响。
- 服务端不会主动断开底层 TCP：页内任务取消时由前端 `abort()` 关闭请求；直连客户端（如 `curl`）若要停止，请自行终止进程。

## 4. 下载接口

```http
GET /d/{id}/{name} HTTP/1.1
```

- `{name}` 仅作为语义化 URL 与 Content-Disposition 依据，不参与定位文件（`/d/{id}` 同样可用）。
- `{id}` 必须是 16 位小写十六进制；服务端**每次请求**重扫内容库目录确认条目仍为软链接且目标为普通文件，否则 404。

### 请求头

| 头 | 说明 |
| --- | --- |
| `Range: bytes=start-end` / `start-` / `-suffix` | 只支持单段；多段、语法错误、起点越界、`total == 0` 时返回 **416** |
| `If-Range: "<version>"` 或 `<version>` | 引号可省略；与当前版本不一致时忽略 Range，返回 200 全量（RFC 9110） |
| `X-LinkDrop-Session: <id>` | 页内下载会话，最长 128 字符；同一会话的多段 Range 合并为同一条传输记录 |
| `X-LinkDrop-Version: <version>` | 续传版本令牌；与会话记录或当前文件版本不一致时返回 **409** |

### 响应头（200 / 206）

| 头 | 说明 |
| --- | --- |
| `Content-Type` | 按扩展名推断（`util::mime_for_ext`），未知为 `application/octet-stream` |
| `Content-Length` | 本次响应体长度（空文件为 0） |
| `Accept-Ranges: bytes` | 始终返回 |
| `Content-Range: bytes start-end/total` | 仅 206 |
| `Content-Disposition: attachment; filename="<ASCII 回退>"; filename*=UTF-8''<百分号编码>` | 纯中文名回退为 `download.<ext>` |
| `ETag: "<version>"` | 即 `"size-mtime"` |
| `Cache-Control: no-store` | |
| `X-Content-Type-Options: nosniff` | |
| `x-linkdrop-version: <version>` | 供前端 `HEAD` 探测与续传校验 |
| `x-transfer-id: <Transfer.id>` | 仅 GET 且已开始记账时 |

### 状态码

| 状态 | 触发条件 | 响应体 |
| --- | --- | --- |
| `200 OK` | 无 Range，或 `If-Range` 不匹配 | 文件字节流（或 HEAD 空体） |
| `206 Partial Content` | 合法单段 Range / 会话续传 | 该段字节流，带 `Content-Range` |
| `404` | ID 非法、条目已移出内容库、目标无法打开或非普通文件 | `{"error":"not_found","message":"..."}` |
| `409` | 会话续传携带的版本令牌 / 记录版本与当前文件不一致 | `{"error":"version_mismatch","message":"文件在断点续传期间发生了变化，请重新开始下载"}` |
| `416` | Range 不可满足 | `{"error":"range_not_satisfiable","message":...}` + `Content-Range: bytes */total` |
| `500` | 读取元数据 / seek 源文件失败 | `{"error":"io_error","message":"..."}` |

- `HEAD` 不做记账、不产生传输记录，只返回上述头。
- 空文件（`total == 0`）：不带 Range 时返回 `200`、`Content-Length: 0`，记录直接记为 `completed`；带 Range 返回 416。

### 断点续传匹配规则（服务端 `begin_segment`）

1. **会话模式**（带 `X-LinkDrop-Session`）：查找同一 `session` + `item_id` 且未被取消的最近记录。
   - 任一版本校验失败 → `409`。
   - `start == 记录已传字节` → 续传：`resumed_count += 1`、`resumed_from = start`、`segments += 1`、`state = active`、清空 `last_error` / `finished_at`。
   - `start` 为其它偏移 → 以新偏移为准重新对齐并计一次续传。
   - `start == 0` → 从头重来，`transferred = 0`。
2. **直连模式**（无会话、`start > 0`）：查找 `session IS NULL`、同一 `item_id` / `total_size` / `version` / `client_ip`、状态可续传（`interrupted` / `failed`）、`transferred == start`、`updated_at` 在 7 天内的最近记录，命中即复用并计一次续传。
3. 否则新建记录（`initial_offset = start`），`resumed_count = 1` 当且仅当 `start > 0`（说明从残余处接续）。

### 记账与终态判定（`finish_segment`）

| 情况 | 结果 |
| --- | --- |
| 分段完整发完且 `transferred >= total_size` | `completed`，写 `finished_at`、`avg_bps` |
| 分段完整发完但 `transferred < total_size`（分块会话中的一块） | `interrupted`（等待下一段 Range，仍可续传） |
| 流被丢弃且无错误（客户端暂停 / 断网 / 关闭页面） | `interrupted`，记录 `transferred` |
| 读源文件出错 / 提前结束 | `failed`，写 `last_error` |
| 记录已被取消，或该分段已被更新的分段落代（generation 过期） | 不修改记录 |

## 5. 上传接口（网页发送到电脑 → 收件箱）

局域网设备在网页端「发送到电脑」把文件分块上传到主机的收件箱（`<数据目录>\inbox\`）。上传目标固定为收件箱目录，**不接受任何路径参数**，与内容库目录完全隔离：上传不会进入内容库，也不会修改或覆盖内容库里的文件。

### UploadStatus

```json
{
  "upload_id": "up-1a2b3c4d5e6f-0001",
  "transfer_id": "tr-1a2b3c4d5e6f-0002",
  "name": "IMG_2041.jpg",
  "size": 3145728,
  "received": 1048576,
  "state": "active",
  "completed": false
}
```

| 字段 | 说明 |
| --- | --- |
| `upload_id` | 上传会话 ID（`up-` 开头），也写入传输记录的 `item_id` / `session` |
| `transfer_id` | 对应的传输记录 ID |
| `received` | 已提交并落盘的字节数（块边界）；续传从该偏移继续 |
| `state` | 与 `Transfer.state` 同一套枚举：`active`（上传中）· `interrupted`（已中断 · 可续传）· `completed`（已完成，已落入收件箱）· `failed`（失败，可续传）· `cancelled`（已取消） |
| `completed` | 是否已完成并落入收件箱 |

### POST /api/uploads/init

请求 `{"name": "照片.jpg", "size": 3145728}`；`size` 上限 256 GiB，`name` 会被清洗（去路径部分、替换非法字符、去结尾点 / 空格、Windows 保留名在主干后加下划线、超长按 160 字符截断并保留扩展名，清洗后为空回退「未命名文件」）。

- 成功 `200 UploadStatus`（`state = "active"`），新建传输记录（`direction = "receive"`、`mode = "upload"`、`item_id = upload_id`、`session = upload_id`），写 `uploads\<upload_id>.json`。
- `size == 0` 的空文件在 init 时直接以最终文件名落盘收件箱并返回 `state = "completed"`、`completed = true`。
- 错误：`403 {"error":"uploads_disabled"}`（主机在「设置」中关闭了接收开关）· `400 {"error":"invalid_name"}` · `413 {"error":"too_large"}` · `500 {"error":"io_error"}`。

### PUT /api/uploads/{id}/data?offset=N

- 请求体为原始分块字节，必须带准确的 `Content-Length`，长度范围 `1 .. 16 MiB`（`MAX_UPLOAD_CHUNK`）；`offset` 必须等于当前 `received`，且 `offset + Content-Length <= size`。
- 分块先流式写入 `uploads/<id>.part` 并从 `offset` 起累计，**完整收到**后才把 `UploadMeta.received` 推进到新偏移（提交点）；客户端中途断开 / 暂停 / 写入出错时，`UploadGuard::drop` 调 `upload_abort_chunk` 把 `.part` 截断回上次提交偏移，状态转为 `interrupted`（仍可续传）或 `failed`（写盘出错）。
- 续传：当上一次状态为 `interrupted` / `failed` 且 `offset > 0` 时，`resumed_count += 1`、`resumed_from = offset`，并追加 `resume` 事件；服务端在状态锁内先把 `.part` 截回 `meta.received`（缺失则归零）再写。
- 分块边界暂停 / 断网：每个分块完整提交后传输记录保持 `active`（等待下一块）；若客户端不再发送下一块（暂停、关页、断网），服务端会把这种空闲的 `active` 归为 `interrupted`（写一条 `interrupted` 事件）：状态查询 `GET /api/uploads/{id}` 时无在途分块且空闲 ≥ 0.4 秒即归并；快照采样（`/api/snapshot` 与 WebSocket 推送，每 500 ms）时无在途分块且空闲 ≥ 2.5 秒自动归并。之后再次 `PUT` 按续传计数。
- 块收完后 `received == size`：把 `.part` 以清洗后的文件名原子改名为 `inbox\<唯一名称>`（同名已存在则改为 `名称 (2).ext`），删除 `uploads/<id>.json`，传输记录置 `completed`，追加 `complete` 事件。
- 成功返回 `200 UploadStatus`（未收完时 `state = "active"`，最后一块后 `state = "completed"`、`completed = true`）。

| 状态 | 错误码 | 触发条件 |
| --- | --- | --- |
| `400` | `missing_offset` | 缺少 `offset` 查询参数 |
| `400` | `empty_chunk` | `Content-Length: 0` |
| `400` | `invalid_range` | 分块范围超出文件大小（响应含 `size`） |
| `403` | `uploads_disabled` | 主机已关闭接收（`accept_uploads = false`） |
| `404` | `not_found` | 上传会话不存在 |
| `409` | `offset_mismatch` | `offset != 当前 received`，响应带 `received`，前端据此对齐后重发 |
| `409` | `busy` | 同一上传已有分块在写，前端短暂退避重试 |
| `409` | `finished` | 上传已完成 / 已取消，响应带 `state` |
| `411` | `length_required` | 缺少合法 `Content-Length` |
| `413` | `chunk_too_large` | 单个分块超过 16 MiB |
| `500` | `io_error` | 写盘失败 |

### GET /api/uploads/{id}

返回该上传的最新 `UploadStatus`：已结束（完成 / 取消）直接取传输记录；否则读取 `uploads/<id>.json`，在无在途分块时把 `.part` 校正回已提交进度并同步到传输记录；若记录停在 `active` 且无在途分块、空闲 ≥ 0.4 秒，则把记录归为 `interrupted`（可续传）并写 `interrupted` 事件。不存在返回 `404 {"error":"not_found"}`。

### POST /api/uploads/{id}/cancel

取消一次未完成的上传：删除 `uploads/<id>.json` 与 `.part`，把传输记录从 `active` / `interrupted` / `failed` 置为 `cancelled`，追加 `cancel` 事件。返回 `200 {"ok": true, "transfer": Transfer}`；已完成的上传属于终态，直接返回原记录、收件箱文件不受影响；未知会话返回 `404 {"error":"not_found"}`。

### 客户端（网页端 `UploadManager`）

- 每次 `PUT` 一个 2 MiB 分块（`CHUNK_SIZE = 2 MiB`），最多 2 个上传并发（`MAX_CONCURRENT = 2`），单文件内分块按偏移顺序发送。
- 任务列表持久化在 `localStorage["linkdrop.uploads.v1"]`：刷新页面后任务变为「已暂停 · 需重新选择文件」，重新选择同一文件（名称与大小一致）即可从服务端 `received` 继续。
- 收到 `409 offset_mismatch` 时以服务端 `received` 为准重新对齐；`409 busy` 稍后重试；页面关闭 / 暂停时中止在途 XHR，服务端自动记为可续传。

## 6. WebSocket

- 地址：`ws://<host>:<port>/ws`（无子协议）。
- 连接建立后立即注册为在线设备，服务端每 **500 ms** 推送一条**纯文本 JSON**——即完整的 `Snapshot` 对象（无外层包装）。
- 客户端发送文本 `ping`，服务端回文本 `pong`；也支持协议级 Ping/Pong 帧。
- 连接断开时客户端从 `clients` 移除，`stats.online_clients` 更新。
- 浏览器端断线后指数退避重连（1s 起，×1.6，上限 6s）；非在线状态每 3s 轮询 `/api/snapshot`。

## 7. 持久化文件格式

### `transfers.jsonl`（事件流，一行一个 `TransferEvent`）

```json
{
  "ts": 1798540012500,
  "action": "resume",
  "direction": "send",
  "transfer_id": "tr-1a2b3c4d5e6f-0001",
  "item_id": "3f9a0c1d2e4b5a6c",
  "file_name": "报告.pdf",
  "client_ip": "192.168.1.20",
  "device": "Chrome · Windows",
  "bytes": 2097152,
  "total": 5000000,
  "percent": 41.94,
  "segments": 2,
  "resumed_from": 2097152,
  "detail": "从 2.00 MB 断点续传"
}
```

`action` 取值：`start`（开始）、`resume`（续传 / 从残余处接续）、`complete`（完成）、`interrupted`（中断）、`fail`（失败）、`cancel`（取消）。`direction` 为 `send`（下载）或 `receive`（上传到电脑）；旧版本写入的事件没有该字段，读取时按 `send` 处理。

### `transfers.log`（中文可读行）

```text
[2026-12-29 19:20:12] [续传] 报告.pdf · 2.00 MB / 4.77 MB (41.9%) · Chrome · Windows (192.168.1.20) · 分段 2 · 续传自 2.00 MB · 从 2.00 MB 断点续传 (#tr-1a2b3c4d5e6f-0001)
[2026-12-29 19:21:03] [续传] [接收] 照片.jpg · 2.00 MB / 3.00 MB (66.7%) · Chrome · Windows (192.168.1.20) · 分段 2 · 续传自 2.00 MB · 从 2.00 MB 断点续传 (#tr-1a2b3c4d5e6f-0002)
```

接收方向的事件在 `[动作]` 后带有 `[接收]` 标记；发送方向格式保持不变。

### `transfers.json`（快照持久化）

顶层是一个 `Transfer` 数组（按 `started_at` 升序），最多 500 条；超出时裁剪最旧的非活动记录；写入采用临时文件 + 原子替换。重新加载时 `active` 记录归一为 `interrupted`（`last_error` 写入“服务曾退出，连接已中断（支持断点续传）”）。

### `state.json`

`{"server_name": "链传 LinkDrop", "port": 8787, "accept_uploads": true}`；桌面端可在「设置」修改服务名称与「允许其它设备发送文件到本机」开关（`accept_uploads`，缺省 `true`）并保存；端口被占用时实际端口以进程内绑定结果为准（不改写用户设置）。文件缺失或字段为空时回退默认值。

### `uploads/`（上传暂存）

每个进行中 / 可续传的上传会话对应一对文件：`uploads\<up-id>.json`（`UploadMeta`：`id`、`name`、`size`、`received`、`created_at`、`updated_at`、`client_ip`、`device`、`user_agent`、`transfer_id`）与 `uploads\<up-id>.part`（已提交数据）。文件收齐后 `.part` 改名移入 `inbox\` 并删除 `.json`。服务启动时 `cleanup_orphan_uploads` 会清理没有对应可续传传输记录的残留。

## 8. 内嵌静态资源

- `web/dist` 下所有文件在编译期生成资源表并内嵌；`assets/*` 带 `Cache-Control: public, max-age=31536000, immutable`，其它（`index.html`、`favicon.svg`）为 `no-cache`。
- 无扩展名的未知路径回退 `index.html`；带扩展名的未知路径返回占位 HTML（正常构建后不会出现）。
- `web/dist` 缺失时 `build.rs` 生成空表，任何路径返回“网页资源尚未构建”的中文占位页。