export type TransferState = "active" | "completed" | "interrupted" | "failed" | "cancelled";

export interface LibraryItem {
  id: string;
  name: string;
  size: number;
  modified_at: number;
  added_at: number;
  target_path: string;
  version: string;
  ext: string;
}

export interface LibraryView {
  items: LibraryItem[];
  total_bytes: number;
  ignored: number;
  broken: number;
  refreshed_at: number;
}

export interface InboxItem {
  id: string;
  name: string;
  size: number;
  modified_at: number;
  ext: string;
}

export interface InboxView {
  dir: string;
  items: InboxItem[];
  total_bytes: number;
  refreshed_at: number;
}

export interface Transfer {
  id: string;
  item_id: string;
  file_name: string;
  total_size: number;
  transferred: number;
  state: TransferState;
  client_ip: string;
  device: string;
  user_agent: string;
  session: string | null;
  started_at: number;
  updated_at: number;
  finished_at: number | null;
  speed_bps: number;
  avg_bps: number;
  segments: number;
  resumed_from: number;
  resumed_count: number;
  initial_offset: number;
  last_error: string | null;
  mode: string;
  version: string;
  direction: "send" | "receive";
}

export interface ClientInfo {
  id: string;
  ip: string;
  device: string;
  user_agent: string;
  connected_at: number;
  last_seen: number;
}

export interface ServerInfo {
  name: string;
  version: string;
  port: number;
  lan_urls: string[];
  started_at: number;
  uptime_secs: number;
  symlink_ok: boolean;
  symlink_note: string;
  library_dir: string;
  logs_dir: string;
  data_dir: string;
  accept_uploads: boolean;
  inbox_dir: string;
  os: string;
}

export interface Stats {
  active_count: number;
  active_speed_bps: number;
  completed_count: number;
  interrupted_count: number;
  total_transferred: number;
  online_clients: number;
  library_count: number;
  library_bytes: number;
  sent_count: number;
  received_count: number;
  inbox_count: number;
  inbox_bytes: number;
}

export interface Snapshot {
  server: ServerInfo;
  library: LibraryView;
  inbox: InboxView;
  active: Transfer[];
  history: Transfer[];
  clients: ClientInfo[];
  stats: Stats;
  symlink_ok: boolean;
  generated_at: number;
}

export interface LogsResponse {
  total: number;
  offset: number;
  limit: number;
  items: Transfer[];
}

/** `POST /api/uploads/init` / `GET /api/uploads/{id}` / 分块 PUT 的统一响应。 */
export interface UploadStatus {
  upload_id: string;
  transfer_id: string;
  name: string;
  size: number;
  received: number;
  state: TransferState;
  completed: boolean;
}