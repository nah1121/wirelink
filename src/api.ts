import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open, save } from "@tauri-apps/plugin-dialog";
import { askFolder, isPhone, type PhoneStatus } from "./phone";
import type {
  Amount, Device, Diagnostics, FilesPage, HistoryEntry, RemoteEntry, Settings, Snapshot, UpdateInfo,
} from "./types";

type Invoke = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
type Listen = <T>(event: string, cb: (payload: T) => void) => () => void;

const inApp = "__TAURI_INTERNALS__" in window;

let invoke: Invoke = tauriInvoke;
let listen: Listen = (event, cb) => {
  let off: (() => void) | undefined;
  let gone = false;
  void tauriListen(event, (e) => cb(e.payload as never)).then((u) => (gone ? u() : (off = u)));
  return () => {
    gone = true;
    off?.();
  };
};

/** `npm run dev` in a normal browser shows the interface with made-up data. Never in a build. */
export async function prepare(): Promise<void> {
  if (import.meta.env.DEV && !inApp) {
    const m = await import("./mock");
    invoke = m.invoke;
    listen = m.listen;
  }
}

export const on: Listen = (event, cb) => listen(event, cb);

export const api = {
  snapshot: () => invoke<Snapshot>("snapshot"),
  diagnostics: () => invoke<Diagnostics>("get_diagnostics"),
  updateSettings: (patch: Partial<Settings>) => invoke<Settings>("update_settings", { patch }),
  updateDevice: (deviceId: string, patch: Partial<Device>) => invoke<Device[]>("update_device", { deviceId, patch }),
  removeDevice: (deviceId: string) => invoke<void>("remove_device", { deviceId }),
  findAddress: (address: string) => invoke<string>("find_address", { address }),
  startPairing: (deviceId: string) => invoke<string>("start_pairing", { deviceId }),
  respondPairing: (sessionId: string, accept: boolean) => invoke<boolean>("respond_pairing", { sessionId, accept }),
  browse: (deviceId: string, path: string) => invoke<RemoteEntry[]>("browse", { deviceId, path }),
  makeFolder: (deviceId: string, path: string) => invoke<void>("make_folder", { deviceId, path }),
  sendPaths: (deviceId: string, paths: string[], dest?: string, label?: string) =>
    invoke<string>("send_paths", { deviceId, paths, dest, label }),
  takeChosen: () => invoke<string[]>("take_chosen"),
  download: (deviceId: string, items: RemoteEntry[]) => invoke<string>("download", { deviceId, items }),
  pause: (id: string) => invoke<void>("pause_transfer", { id }),
  cancel: (id: string) => invoke<void>("cancel_transfer", { id }),
  resume: (id: string) => invoke<void>("resume_transfer", { id }),
  removeTransfer: (id: string) => invoke<boolean>("remove_transfer", { id }),
  clearFinished: () => invoke<void>("clear_finished"),
  transferFiles: (id: string, onlyFailed: boolean, offset: number, limit: number) =>
    invoke<FilesPage>("transfer_files", { id, onlyFailed, offset, limit }),
  respondIncoming: (requestId: string, accept: boolean) => invoke<boolean>("respond_incoming", { requestId, accept }),
  sendText: (deviceId: string, text: string) => invoke<void>("send_text", { deviceId, text }),
  dismissText: (id: string) => invoke<void>("dismiss_text", { id }),
  openSaved: (id: string, reveal: boolean, fileId?: string) => invoke<void>("open_saved", { id, fileId, reveal }),
  openFolder: (which: "download" | "shared") => invoke<void>("open_folder", { which }),
  leftovers: () => invoke<Amount>("leftover_files"),
  cleanLeftovers: () => invoke<Amount>("clean_leftovers"),
  personalFolders: () => invoke<{ name: string; path: string }[]>("personal_folders"),
  measure: (path: string) => invoke<Amount>("measure", { path }),
  fixAdapter: (interfaceName: string) => invoke<string>("fix_adapter", { interfaceName }),
  history: () => invoke<HistoryEntry[]>("get_history"),
  clearHistory: () => invoke<void>("clear_history"),
  saveReport: (path: string) => invoke<void>("save_report", { path }),
  checkForUpdate: () => invoke<UpdateInfo | null>("check_for_update"),
  phoneStatus: () => invoke<PhoneStatus>("phone_status"),
  phoneSettings: (what: string) => invoke<void>("phone_settings", { what }),
  phonePick: () => invoke<string[]>("phone_pick"),
  phoneLook: (dark: boolean) => invoke<void>("phone_look", { dark }),
  phoneFolders: (path: string) =>
    invoke<{ path: string; parent: string | null; folders: { name: string; path: string }[] }>("phone_folders", { path }),
  installUpdate: () => invoke<void>("install_update"),
};

/** System pickers. Empty when the user cancels. */
export async function pickFiles(): Promise<string[]> {
  if (isPhone) return api.phonePick();
  if (!inApp) return ["C:\\Users\\me\\Documents\\Budget.xlsx"];
  const r = await open({ multiple: true, title: "Choose files to send" });
  return r === null ? [] : Array.isArray(r) ? r : [r];
}

export async function pickFolder(title: string): Promise<string | null> {
  if (isPhone) return askFolder(title);
  if (!inApp) return "D:\\Files";
  const r = await open({ directory: true, title });
  return typeof r === "string" ? r : null;
}

export async function pickReportPath(): Promise<string | null> {
  if (!inApp) return "report.txt";
  return save({ defaultPath: "wirelink-report.txt", filters: [{ name: "Text", extensions: ["txt"] }] });
}

export type DropEvent = { type: "over" } | { type: "leave" } | { type: "drop"; paths: string[] };

export function onFileDrop(cb: (e: DropEvent) => void): () => void {
  if (!inApp || isPhone) return () => {};
  let off: (() => void) | undefined;
  let gone = false;
  void getCurrentWebview()
    .onDragDropEvent(({ payload: p }) => {
      if (p.type === "drop") cb({ type: "drop", paths: p.paths });
      else cb({ type: p.type === "leave" ? "leave" : "over" });
    })
    .then((u) => (gone ? u() : (off = u)));
  return () => {
    gone = true;
    off?.();
  };
}
