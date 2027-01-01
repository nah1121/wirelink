/* Mirrors what the Rust side sends. Times are Unix seconds. */

export type Reachability = "unknown" | "reachable" | "refused" | "timed_out" | "unreachable";
export type CableKind = "usb4_thunderbolt" | "direct_ethernet" | "usb_ethernet_adapter" | "unknown_wired" | "phone_usb" | "home_network" | "wifi";
export type LinkMode = "wired" | "wireless";
export type DuplicatePolicy = "rename" | "replace" | "skip";

export interface Peer {
  device_id: string;
  device_name: string;
  os: string;
  ip: string;
  port: number;
  interface_name: string;
  cable_kind: CableKind;
  trusted: boolean;
  reachability: Reachability;
  proto: number;
  identity_changed: boolean;
}

export interface Device {
  device_id: string;
  name: string;
  os: string;
  last_seen_epoch: number;
  auto_accept: boolean;
  allow_browse: boolean;
  mark_downloads: boolean;
}

export interface Settings {
  device_name: string;
  shared_dir: string;
  shared_warning: string | null;
  download_dir: string;
  auto_accept: boolean;
  duplicate_policy: DuplicatePolicy;
  auto_resume: boolean;
  history_enabled: boolean;
  start_with_windows: boolean;
  close_to_tray: boolean;
  notifications: boolean;
  onboarded: boolean;
  mode: LinkMode;
  discoverable: boolean;
}

export type BatchState =
  | "preparing" | "queued" | "awaiting_approval" | "active" | "waiting_for_peer" | "paused"
  | "completed" | "partial" | "failed" | "cancelled" | "declined";

export interface Batch {
  id: string;
  direction: "send" | "receive";
  local: boolean;
  peer_id: string;
  peer_name: string;
  label: string;
  state: BatchState;
  note: string | null;
  stopped_by_peer: boolean;
  file_count: number;
  files_done: number;
  files_failed: number;
  files_skipped: number;
  total_bytes: number;
  done_bytes: number;
  speed: number;
  eta_secs: number | null;
  current_file: string;
  problems: string[];
  problem_count: number;
  saved_path: string | null;
  created_epoch: number;
  finished_epoch: number;
  can_pause: boolean;
  can_resume: boolean;
  can_retry: boolean;
}

export interface FileItem {
  id: string;
  rel: string;
  is_dir: boolean;
  size: number;
  state: "queued" | "active" | "done" | "failed" | "skipped";
  done_bytes: number;
  error: string | null;
  saved_path: string | null;
}

export interface FilesPage {
  total: number;
  files: FileItem[];
}

export interface RemoteEntry {
  name: string;
  relative_path: string;
  is_dir: boolean;
  size: number;
  modified_epoch: number;
}

export interface IncomingRequest {
  request_id: string;
  peer_id: string;
  peer_name: string;
  kind: "files" | "text";
  label: string;
  file_count: number;
  total_bytes: number;
}

export interface PairingView {
  session_id: string;
  stage: "connecting" | "compare" | "waiting" | "done" | "failed";
  device_id: string;
  peer_name: string;
  code: string | null;
  incoming: boolean;
  replaces: boolean;
  message: string | null;
}

export interface ReceivedText {
  id: string;
  peer_name: string;
  text: string;
  received_epoch: number;
}

export interface Adapter {
  name: string;
  description: string;
  ip: string;
  kind: CableKind;
  has_default_gateway: boolean;
  is_link_local: boolean;
  fixed_address: boolean;
  speed_hint_mbps: number | null;
  eligible_for_binding: boolean;
  note: string;
}

export interface Diagnostics {
  has_cable_link: boolean;
  active_interfaces: Adapter[];
  status: "ready" | "waiting_for_ip" | "no_cable_detected" | "no_network" | "router_only" | "listener_failed";
  headline: string;
  recommendations: string[];
  os: string;
}

export interface HistoryEntry {
  id: string;
  direction: "send" | "receive";
  peer_name: string;
  file_name: string;
  total_bytes: number;
  status: string;
  error: string | null;
  saved_path: string | null;
  finished_epoch: number;
  file_count: number;
  files_failed: number;
  text: string | null;
}

export interface Snapshot {
  version: string;
  os: string;
  settings: Settings;
  devices: Device[];
  peers: Peer[];
  transfers: Batch[];
  requests: IncomingRequest[];
  texts: ReceivedText[];
  pairing: PairingView | null;
  notes: string[];
}

export interface Amount {
  files: number;
  bytes: number;
}

export interface UpdateInfo {
  version: string;
  current: string;
  notes: string | null;
}
