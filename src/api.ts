import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import type {
  AppConfig,
  DiagnosticReport,
  HistoryEntry,
  IncomingRequest,
  PairingPrompt,
  PeerInfo,
  ReceivedText,
  UpdateInfo,
  RemoteEntry,
  TransferJob,
} from "./types";

export const api = {
  getDiagnostics: () => invoke<DiagnosticReport>("get_diagnostics"),
  getPeers: () => invoke<PeerInfo[]>("get_peers"),
  getConfig: () => invoke<AppConfig>("get_config"),
  saveConfig: (config: AppConfig) => invoke<AppConfig>("save_config", { config }),
  applyPrivilegeOptimizations: (interfaceName: string) =>
    invoke<string[]>("apply_privilege_optimizations", { interfaceName }),
  requestPairingInfo: (peerId: string) =>
    invoke<PairingPrompt>("request_pairing_info", { peerId }),
  trustPeer: (deviceId: string, fingerprintSha256: string) =>
    invoke<void>("trust_peer", { deviceId, fingerprintSha256 }),
  removeTrustedPeer: (deviceId: string) =>
    invoke<void>("remove_trusted_peer", { deviceId }),
  sendFiles: (peerId: string, filePaths: string[], remoteSubdir?: string) =>
    invoke<TransferJob[]>("send_files", {
      peerId,
      filePaths,
      remoteSubdir: remoteSubdir ?? "",
    }),
  sendPaths: (peerId: string, paths: string[], remoteSubdir?: string) =>
    invoke<TransferJob[]>("send_paths", { peerId, paths, remoteSubdir: remoteSubdir ?? "" }),
  retryTransfer: (transferId: string) => invoke<void>("retry_transfer", { transferId }),
  pauseTransfer: (transferId: string) => invoke<void>("pause_transfer", { transferId }),
  sendFolder: (peerId: string, folderPath: string, remoteSubdir?: string) =>
    invoke<TransferJob[]>("send_folder", {
      peerId,
      folderPath,
      remoteSubdir: remoteSubdir ?? "",
    }),
  browseRemoteDir: (peerId: string, relativePath: string) =>
    invoke<RemoteEntry[]>("browse_remote_dir", { peerId, relativePath }),
  pullRemoteFile: (peerId: string, relativePath: string) =>
    invoke<TransferJob>("pull_remote_file", { peerId, relativePath }),
  pullRemoteFolder: (peerId: string, relativePath: string) =>
    invoke<TransferJob[]>("pull_remote_folder", { peerId, relativePath }),
  createRemoteDir: (peerId: string, relativePath: string) =>
    invoke<void>("create_remote_dir", { peerId, relativePath }),
  getTransfers: () => invoke<TransferJob[]>("get_transfers"),
  fixAdapterIp: (interfaceName: string) =>
    invoke<string>("fix_adapter_ip", { interfaceName }),
  cancelTransfer: (transferId: string) =>
    invoke<void>("cancel_transfer", { transferId }),
  respondIncoming: (requestId: string, accept: boolean) =>
    invoke<void>("respond_incoming", { requestId, accept }),
  sendText: (peerId: string, text: string) => invoke<void>("send_text", { peerId, text }),
  onTextReceived: (cb: (t: ReceivedText) => void): Promise<UnlistenFn> =>
    listen<ReceivedText>("text-received", (e) => cb(e.payload)),
  checkForUpdate: () => invoke<UpdateInfo | null>("check_for_update"),
  installUpdate: () => invoke<void>("install_update"),
  getHistory: () => invoke<HistoryEntry[]>("get_history"),
  clearHistory: () => invoke<void>("clear_history"),
  onIncomingRequest: (cb: (r: IncomingRequest) => void): Promise<UnlistenFn> =>
    listen<IncomingRequest>("incoming-request", (e) => cb(e.payload)),
  onIncomingClosed: (cb: (requestId: string) => void): Promise<UnlistenFn> =>
    listen<string>("incoming-closed", (e) => cb(e.payload)),
  onTransfersUpdated: (cb: (jobs: TransferJob[]) => void): Promise<UnlistenFn> =>
    listen<TransferJob[]>("transfers-updated", (e) => cb(e.payload)),
  onPeersUpdated: (cb: (peers: PeerInfo[]) => void): Promise<UnlistenFn> =>
    listen<PeerInfo[]>("peers-updated", (e) => cb(e.payload)),
  onDiagnosticsUpdated: (cb: (report: DiagnosticReport) => void): Promise<UnlistenFn> =>
    listen<DiagnosticReport>("diagnostics-updated", (e) => cb(e.payload)),
};
