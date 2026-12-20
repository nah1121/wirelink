export type CableKind =
  | "usb4_thunderbolt"
  | "direct_ethernet"
  | "usb_ethernet_adapter"
  | "unknown_wired";

export interface CableInterface {
  name: string;
  ip: string;
  netmask: string;
  ipv6_link_local?: string | null;
  kind: CableKind;
  has_default_gateway: boolean;
  is_link_local: boolean;
  mtu?: number | null;
  speed_hint_mbps?: number | null;
  eligible_for_binding: boolean;
  note: string;
}

export interface DiagnosticReport {
  has_cable_link: boolean;
  active_interfaces: CableInterface[];
  status: "ready" | "waiting_for_ip" | "no_cable_detected" | "possible_charge_only_or_non_usb4";
  headline: string;
  recommendations: string[];
  is_elevated: boolean;
  elevated_mode_enabled: boolean;
  privilege_notes: string[];
}

export type Reachability = "unknown" | "reachable" | "refused" | "timed_out" | "unreachable";

export interface PeerInfo {
  device_id: string;
  device_name: string;
  os: string;
  ip: string;
  port: number;
  interface_name: string;
  cable_kind: CableKind;
  fingerprint_sha256: string;
  trusted: boolean;
  last_seen_epoch: number;
  reachability?: Reachability;
}

export interface RemoteEntry {
  name: string;
  relative_path: string;
  is_dir: boolean;
  size: number;
  modified_epoch: number;
}

export type TransferDirection = "send" | "receive";
export type TransferStatus =
  | "queued"
  | "awaiting_approval"
  | "hashing"
  | "transferring"
  | "verifying"
  | "completed"
  | "failed"
  | "cancelled"
  | "paused"
  | "declined"
  | "skipped";

export interface TransferJob {
  id: string;
  direction: TransferDirection;
  peer_name: string;
  file_name: string;
  relative_path: string;
  total_bytes: number;
  transferred_bytes: number;
  speed_bytes_per_sec: number;
  blake3_hex?: string | null;
  status: TransferStatus;
  error?: string | null;
  resumed_from_byte: number;
  saved_path?: string | null;
  can_resume?: boolean;
}

export interface IncomingRequest {
  request_id: string;
  peer_name: string;
  kind: "files" | "text";
  label: string;
  file_count: number;
  total_bytes: number;
}

export interface HistoryEntry {
  id: string;
  direction: TransferDirection;
  peer_name: string;
  file_name: string;
  total_bytes: number;
  status: TransferStatus;
  error?: string | null;
  saved_path?: string | null;
  finished_epoch: number;
}

export type DuplicatePolicy = "rename" | "replace" | "skip";

export interface AppConfig {
  device_id: string;
  device_name: string;
  shared_dir: string;
  download_dir: string;
  listen_port: number;
  elevated_mode: boolean;
  target_usb4_mtu: number;
  require_pairing_pin: boolean;
  trusted_peers: Record<string, string>;
  auto_accept: boolean;
  duplicate_policy: DuplicatePolicy;
  history_enabled: boolean;
  start_with_windows: boolean;
  close_to_tray: boolean;
  notifications: boolean;
}

export interface PairingPrompt {
  peer_id: string;
  peer_name: string;
  ip: string;
  fingerprint_sha256: string;
  fingerprint_short: string;
  pin: string;
}

export interface ReceivedText {
  id: string;
  peer_name: string;
  text: string;
  received_epoch: number;
}

export interface UpdateInfo {
  version: string;
  current: string;
  notes?: string | null;
}
