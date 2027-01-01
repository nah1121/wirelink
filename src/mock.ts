/* Made-up data for `npm run dev` in a normal browser. Pick a scene with ?s=busy|new|offline|empty|ask|text|pair|send. Add &wifi for wireless mode. */
import type { Batch, Device, Diagnostics, HistoryEntry, Peer, RemoteEntry, Settings, Snapshot } from "./types";

const scene = new URLSearchParams(location.search).get("s") ?? "busy";
const now = Math.floor(Date.now() / 1000);
const subs = new Map<string, Set<(p: unknown) => void>>();
const emit = (ev: string, p: unknown) => subs.get(ev)?.forEach((f) => f(p));

export function listen<T>(ev: string, cb: (p: T) => void): () => void {
  if (!subs.has(ev)) subs.set(ev, new Set());
  subs.get(ev)!.add(cb as (p: unknown) => void);
  return () => subs.get(ev)!.delete(cb as (p: unknown) => void);
}

const peer = (id: string, name: string, more: Partial<Peer> = {}): Peer => ({
  device_id: id, device_name: name, os: "windows", ip: "fe80::1%12", port: 54321, interface_name: "Ethernet 5",
  cable_kind: "usb_ethernet_adapter", trusted: true, reachability: "reachable", proto: 1, identity_changed: false, ...more,
});
const device = (id: string, name: string, os: string): Device => ({
  device_id: id, name, os, last_seen_epoch: now - 90000, auto_accept: false, allow_browse: true, mark_downloads: false,
});
const batch = (id: string, more: Partial<Batch>): Batch => ({
  id, direction: "send", local: true, peer_id: "p1", peer_name: "Studio PC", label: "Files", state: "completed", note: null,
  stopped_by_peer: false, file_count: 1, files_done: 0, files_failed: 0, files_skipped: 0, total_bytes: 5e6, done_bytes: 0, speed: 0,
  eta_secs: null, current_file: "", problems: [], problem_count: 0, saved_path: null, created_epoch: now, finished_epoch: 0,
  can_pause: false, can_resume: false, can_retry: false, ...more,
});

const fresh = scene === "new";
let settings: Settings = {
  device_name: "Home Laptop", shared_dir: "C:\\Users\\me\\WireLinkShared", shared_warning: null,
  download_dir: "C:\\Users\\me\\Downloads\\WireLink", auto_accept: false, duplicate_policy: "rename", auto_resume: true, history_enabled: true,
  start_with_windows: false, close_to_tray: true, notifications: true, onboarded: !fresh,
  mode: new URLSearchParams(location.search).has("wifi") ? "wireless" : "wired", discoverable: true,
};
let devices = fresh ? [] : [device("p1", "Studio PC", "windows"), device("p2", "MacBook Air", "macos"), device("p4", "Somebody's Galaxy Tab", "android")];
const peers: Peer[] = fresh ? [peer("p3", "Office PC", { trusted: false })]
  : scene === "offline" ? [peer("p1", "Studio PC", { reachability: "timed_out", ip: "169.254.10.2" })]
  : scene === "empty" ? [] : [peer("p1", "Studio PC"), peer("p4", "Somebody's Galaxy Tab", { os: "android" }), peer("p3", "Office PC", { trusted: false })];
let transfers: Batch[] = scene === "busy" || scene === "ask" ? [
  batch("a", { label: "Summer trip", state: "active", file_count: 1840, files_done: 712, total_bytes: 24.6e9, done_bytes: 9.3e9, speed: 236e6, eta_secs: 65, current_file: "Summer trip/Day 4/DSC_0713.RAW", can_pause: true }),
  batch("b", { label: "Client archive with a really long folder name that has to be cut somewhere.zip", direction: "receive", state: "waiting_for_peer", total_bytes: 3e9, done_bytes: 1.1e9, can_pause: true }),
  batch("c", { label: "Backup", state: "paused", stopped_by_peer: true, file_count: 220, files_done: 80, total_bytes: 9e9, done_bytes: 4e9, can_resume: true }),
  batch("d", { label: "Projects", state: "partial", file_count: 340, files_done: 338, files_failed: 2, total_bytes: 1.2e9, done_bytes: 1.19e9, can_retry: true, finished_epoch: now - 400 }),
  batch("e", { label: "Budget 2026.xlsx", direction: "receive", state: "completed", files_done: 1, total_bytes: 482000, done_bytes: 482000, saved_path: "x", finished_epoch: now - 900 }),
  batch("f", { label: "setup.iso", state: "declined", note: "Studio PC did not accept this.", can_retry: true, finished_epoch: now - 5000 }),
] : [];
const onPhone = new URLSearchParams(location.search).has("phone");
const diag: Diagnostics = scene === "empty" ? {
  has_cable_link: false, active_interfaces: [], status: "no_cable_detected", headline: "No cable connection found", os: "windows",
  recommendations: ["Connect the two computers with a network (Ethernet) cable. If a computer has no network port, use a USB network adapter.", "Charging cables do not work."],
} : {
  has_cable_link: true, status: "ready", headline: "Cable ready: USB network adapter", recommendations: [], os: "windows",
  active_interfaces: [
    { name: "Ethernet 5", description: "USB2.0 Ethernet Adapter", ip: "192.168.7.1", kind: "usb_ethernet_adapter", has_default_gateway: false, is_link_local: false, fixed_address: false, speed_hint_mbps: 2500, eligible_for_binding: true, note: "" },
    { name: "Ethernet", description: "Realtek PCIe GbE", ip: "192.168.1.20", kind: "direct_ethernet", has_default_gateway: true, is_link_local: false, fixed_address: false, speed_hint_mbps: 1000, eligible_for_binding: false, note: "" },
  ],
};
const entry = (name: string, is_dir: boolean, size: number, ago: number, base: string): RemoteEntry =>
  ({ name, is_dir, size, modified_epoch: now - ago, relative_path: base ? `${base}/${name}` : name });
if (settings.mode === "wireless") {
  peers.forEach((p) => Object.assign(p, { cable_kind: "wifi", interface_name: "WiFi", ip: "192.168.1.31" }));
  Object.assign(diag, scene === "empty" ? { status: "no_network", headline: "This computer is not on a network", recommendations: ["Connect both computers to the same Wi-Fi or router."] } : {
    headline: "Network ready: Wi-Fi",
    active_interfaces: [{ name: "WiFi", description: "Intel(R) Wi-Fi 6E AX211 160MHz", ip: "192.168.1.20", kind: "wifi", has_default_gateway: true, is_link_local: false, fixed_address: false, speed_hint_mbps: 1201, eligible_for_binding: true, note: "" }],
  });
}
if (onPhone) {
  Object.assign(settings, { device_name: "Tab S9", shared_dir: "/storage/emulated/0/WireLinkShared", download_dir: "/storage/emulated/0/Download/WireLink" });
  Object.assign(diag, { os: "android" });
}
const tree: Record<string, string[]> = { "/storage/emulated/0": ["DCIM", "Documents", "Download", "Music", "Pictures"], "/storage/emulated/0/DCIM": ["Camera", "Screenshots"] };
const history: HistoryEntry[] = [
  { id: "h1", direction: "receive", peer_name: "Studio PC", file_name: "Budget 2026.xlsx", total_bytes: 482000, status: "completed", error: null, saved_path: "x", finished_epoch: now - 900, file_count: 1, files_failed: 0, text: null },
  { id: "h2", direction: "send", peer_name: "Studio PC", file_name: "Projects", total_bytes: 1.2e9, status: "partial", error: null, saved_path: null, finished_epoch: now - 4000, file_count: 340, files_failed: 2, text: null },
  { id: "h3", direction: "receive", peer_name: "MacBook Air", file_name: "https://example.com/meeting", total_bytes: 27, status: "completed", error: null, saved_path: null, finished_epoch: now - 100000, file_count: 0, files_failed: 0, text: "https://example.com/meeting" },
];
const view = (stage: string) => ({ session_id: "s", stage, peer_name: "Office PC", code: "482 913", incoming: false, replaces: false, message: null });

const calls: Record<string, (a: any) => unknown> = {
  snapshot: (): Snapshot => ({
    version: "0.3.0", os: onPhone ? "android" : "windows", settings, devices, peers, transfers, notes: [],
    requests: scene === "ask" ? [{ request_id: "r", peer_id: "p1", peer_name: "Studio PC", kind: "files", label: "Wedding video", file_count: 48, total_bytes: 61e9 }] : [],
    texts: scene === "text" ? [{ id: "t", peer_name: "Studio PC", text: "Wi-Fi name: Guest\nhttps://example.com/form", received_epoch: now - 60 }] : [],
    pairing: null,
  }),
  get_diagnostics: () => diag,
  update_settings: ({ patch }) => (settings = { ...settings, ...patch }),
  update_device: ({ deviceId, patch }) => (devices = devices.map((d) => (d.device_id === deviceId ? { ...d, ...patch } : d))),
  find_address: () => "Office PC",
  start_pairing: () => { emit("pairing", view("connecting")); setTimeout(() => emit("pairing", view("compare")), 600); return "s"; },
  respond_pairing: ({ accept }) => { emit("pairing", view(accept ? "waiting" : "failed")); if (accept) setTimeout(() => emit("pairing", view("done")), 1500); return true; },
  browse: ({ path }) => path.includes("Empty") ? [] : [
    entry("Photos", true, 0, 86400, path), entry("Empty", true, 0, 9e5, path), entry("Work", true, 0, 4e6, path),
    entry("Contract final.pdf", false, 2.4e6, 7200, path), entry("Film 10.mp4", false, 4.7e9, 1e6, path), entry("Film 2.mp4", false, 3.9e9, 2e6, path), entry("notes.txt", false, 812, 60, path),
  ],
  transfer_files: ({ onlyFailed }) => {
    const all = [
      { id: "1", rel: "Projects/locked.db", is_dir: false, size: 1e6, state: "failed", done_bytes: 0, error: "This file is open in another program.", saved_path: null },
      { id: "2", rel: "Projects/a/readme.md", is_dir: false, size: 2000, state: "done", done_bytes: 2000, error: null, saved_path: null },
    ].filter((f) => !onlyFailed || f.state === "failed");
    return { total: all.length, files: all };
  },
  take_chosen: () => (scene === "send" ? ["C:\\Users\\me\\Pictures\\Summer trip", "C:\\Users\\me\\Budget.xlsx"] : []),
  leftover_files: () => ({ files: 3, bytes: 1.4e9 }),
  clean_leftovers: () => ({ files: 3, bytes: 1.4e9 }),
  personal_folders: () => ["Documents", "Pictures", "Desktop", "Downloads"].map((n) => ({ name: n, path: `C:\\Users\\me\\${n}` })),
  measure: ({ path }) => ({ files: path.length * 40, bytes: path.length * 3e8 }),
  get_history: () => history,
  remove_transfer: ({ id }) => { transfers = transfers.filter((t) => t.id !== id); emit("transfers", transfers); return true; },
  phone_status: () => ({ files: scene !== "access", notifications: scene !== "access", battery: false, front: true, usb: scene === "usb" }),
  phone_folders: ({ path }) => path === "" ? { path, parent: null, folders: [{ name: "Internal storage", path: "/storage/emulated/0" }, { name: "SD card", path: "/storage/1234-5678" }] }
    : { path, parent: path === "/storage/emulated/0" ? "" : path.replace(/\/[^/]+$/, ""), folders: (tree[path] ?? []).map((name) => ({ name, path: `${path}/${name}` })) },
  phone_pick: () => ["/storage/emulated/0/DCIM/Camera/20270101_120000.jpg"],
  check_for_update: () => ({ version: "0.4.0", current: "0.3.1", notes: "Android app and faster recovery." }),
};

export async function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  await new Promise((r) => setTimeout(r, 80));
  return (calls[cmd]?.(args) ?? null) as T;
}

if (scene === "pair") setTimeout(() => emit("pairing", { ...view("compare"), incoming: true, replaces: true }), 500);
