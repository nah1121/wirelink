import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getVersion } from "@tauri-apps/api/app";
import {
  ArrowLeftRight,
  Cable,
  CheckCircle2,
  Folder,
  FolderPlus,
  FolderUp,
  HardDrive,
  History as HistoryIcon,
  Monitor,
  Moon,
  Pause,
  Play,
  RefreshCw,
  Send,
  Sun,
  Settings,
  ShieldCheck,
  Upload,
  Download,
  File as FileIcon,
  AlertTriangle,
  X,
} from "lucide-react";
import { api } from "./api";
import { Loader, LogoMark } from "./components/Logo";
import { loadAccent, loadTheme, saveAndApply } from "./theme";
import type { AccentChoice, ThemeChoice } from "./theme";
import type {
  AppConfig,
  CableKind,
  DiagnosticReport,
  DuplicatePolicy,
  HistoryEntry,
  IncomingRequest,
  PairingPrompt,
  PeerInfo,
  ReceivedText,
  RemoteEntry,
  UpdateInfo,
  TransferJob,
} from "./types";

type Tab = "transfer" | "browse" | "history" | "diagnostics" | "settings";

const STATUS_LABEL: Record<string, string> = {
  queued: "Queued",
  awaiting_approval: "Waiting for the other PC to accept",
  hashing: "Preparing",
  transferring: "Transferring",
  verifying: "Verifying",
  completed: "Done",
  failed: "Failed",
  cancelled: "Cancelled",
  paused: "Paused",
  declined: "Declined",
  skipped: "Skipped",
};
const CANCELLABLE = new Set(["queued", "awaiting_approval", "hashing", "transferring", "paused"]);
const PAUSABLE = new Set(["queued", "awaiting_approval", "hashing", "transferring"]);

function formatWhen(epoch: number): string {
  return new Date(epoch * 1000).toLocaleString();
}

function formatBytes(bytes: number): string {
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  return `${(bytes / Math.pow(1024, i)).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

function cableLabel(kind: CableKind): string {
  switch (kind) {
    case "usb4_thunderbolt":
      return "USB4 / Thunderbolt";
    case "direct_ethernet":
      return "Direct Ethernet";
    case "usb_ethernet_adapter":
      return "USB–RJ45 Adapter";
    default:
      return "Wired Link";
  }
}


/** Plain-language explanation for a peer that is visible on the cable but cannot be reached. */
function reachabilityHint(peer: PeerInfo): { title: string; steps: string[] } | null {
  switch (peer.reachability) {
    case "refused":
      return {
        title: `${peer.device_name} answered, but WireLink is not listening`,
        steps: [
          `Close and reopen WireLink on ${peer.device_name}.`,
          `Make sure both PCs use the same WireLink version and port (${peer.port}).`,
        ],
      };
    case "timed_out":
      return {
        title: `Found ${peer.device_name} on the cable, but cannot connect`,
        steps: [
          `On ${peer.device_name}, install WireLink with the setup .exe (it opens the firewall ports), or allow TCP ${peer.port} and UDP 54322 in the firewall.`,
          "Unplug and re-plug the cable on both PCs, then wait up to 30 seconds.",
          "If it keeps failing, that PC's network adapter may be sending but not receiving. Try another USB port or adapter.",
        ],
      };
    case "unreachable":
      return {
        title: `No route to ${peer.device_name}`,
        steps: [
          "Set both PCs' adapters to automatic IP, or give them addresses in the same subnet.",
          "Unplug and re-plug the cable, then wait up to 30 seconds.",
        ],
      };
    default:
      return null;
  }
}


/**
 * If this PC's cable adapter holds a manual address while the peer is on automatic
 * 169.254.x.x addressing and cannot be reached, the two sides are on different networks.
 * Returns the adapter to switch back to automatic, or null.
 */
function adapterNeedingAutoIp(peer: PeerInfo, diag: DiagnosticReport | null): string | null {
  if (peer.reachability !== "timed_out" && peer.reachability !== "unreachable") return null;
  if (!/^169\.254\./.test(peer.ip)) return null;
  const iface = diag?.active_interfaces.find((i) => i.name === peer.interface_name);
  if (!iface || !iface.eligible_for_binding || iface.has_default_gateway) return null;
  if (iface.is_link_local || iface.ip.includes(":")) return null;
  return iface.name;
}

export default function App() {
  const [tab, setTab] = useState<Tab>("transfer");
  const [diag, setDiag] = useState<DiagnosticReport | null>(null);
  const [peers, setPeers] = useState<PeerInfo[]>([]);
  const [selectedPeerId, setSelectedPeerId] = useState<string>("");
  const [transfers, setTransfers] = useState<TransferJob[]>([]);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [entries, setEntries] = useState<RemoteEntry[]>([]);
  const [remotePath, setRemotePath] = useState<string>("");
  const [newDirName, setNewDirName] = useState<string>("");
  const [statusMessage, setStatusMessage] = useState<string>("");
  const [updateNote, setUpdateNote] = useState<string>("");
  const [pairingPrompt, setPairingPrompt] = useState<PairingPrompt | null>(null);
  const [dragging, setDragging] = useState(false);
  const [theme, setTheme] = useState<ThemeChoice>(loadTheme());
  const [accent, setAccent] = useState<AccentChoice>(loadAccent());
  const [booted, setBooted] = useState(false);
  const [splashGone, setSplashGone] = useState(false);
  const [browseLoading, setBrowseLoading] = useState(false);
  const [textBusy, setTextBusy] = useState(false);
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [version, setVersion] = useState("");
  const [updateBusy, setUpdateBusy] = useState(false);
  const [draft, setDraft] = useState("");
  const [texts, setTexts] = useState<ReceivedText[]>([]);
  const [incoming, setIncoming] = useState<IncomingRequest[]>([]);
  const [history, setHistory] = useState<HistoryEntry[]>([]);

  const selectedPeer = peers.find((p) => p.device_id === selectedPeerId) ?? peers[0] ?? null;

  useEffect(() => {
    // Show the splash for at least a moment so it never just flashes.
    void Promise.all([refreshAll(), new Promise((r) => setTimeout(r, 1400))]).then(() => {
      setBooted(true);
      window.setTimeout(() => setSplashGone(true), 350);
    });
    const unsubs: Array<() => void> = [];
    void api.onDiagnosticsUpdated(setDiag).then((fn) => unsubs.push(fn));
    void api.onPeersUpdated((list) => {
      setPeers(list);
      setSelectedPeerId((prev) => prev || list[0]?.device_id || "");
    }).then((fn) => unsubs.push(fn));
    void api.onTransfersUpdated(setTransfers).then((fn) => unsubs.push(fn));
    void api
      .onIncomingRequest((r) => setIncoming((q) => (q.some((x) => x.request_id === r.request_id) ? q : [...q, r])))
      .then((fn) => unsubs.push(fn));
    void api.onTextReceived((t) => setTexts((l) => [t, ...l].slice(0, 20))).then((fn) => unsubs.push(fn));
    void api
      .onIncomingClosed((id) => setIncoming((q) => q.filter((x) => x.request_id !== id)))
      .then((fn) => unsubs.push(fn));

    return () => {
      unsubs.forEach((fn) => fn());
    };
  }, []);

  useEffect(() => {
    if (tab === "browse" && selectedPeer?.trusted) {
      void loadRemoteDir(selectedPeer.device_id, remotePath);
    }
  }, [tab, selectedPeer?.device_id, selectedPeer?.trusted, remotePath]);

  // History is read from disk when the tab opens and whenever a transfer finishes.
  const finishedCount = transfers.filter((t) =>
    ["completed", "failed", "cancelled", "declined", "skipped"].includes(t.status),
  ).length;
  useEffect(() => {
    if (tab === "history") void api.getHistory().then(setHistory).catch(() => undefined);
  }, [tab, finishedCount]);

  // Drag files or folders from Explorer / Finder onto the window to send them.
  const dropTarget = useRef<{ peerId: string | null; subdir: string }>({ peerId: null, subdir: "" });
  dropTarget.current = {
    peerId: selectedPeer?.trusted ? selectedPeer.device_id : null,
    subdir: tab === "browse" ? remotePath : "",
  };
  useEffect(() => {
    let off: (() => void) | undefined;
    void getCurrentWebview()
      .onDragDropEvent((event) => {
        const t = event.payload.type;
        if (t === "enter" || t === "over") setDragging(true);
        else if (t === "leave") setDragging(false);
        else if (t === "drop") {
          setDragging(false);
          const { peerId, subdir } = dropTarget.current;
          if (!peerId) {
            setStatusMessage("Pair with a PC and select it before dropping files.");
            return;
          }
          if (event.payload.paths.length === 0) return;
          void api
            .sendPaths(peerId, event.payload.paths, subdir)
            .then((jobs) => setStatusMessage(`Queued ${jobs.length} file(s)`))
            .catch((e) => setStatusMessage(`Send failed: ${String(e)}`));
        }
      })
      .then((fn) => {
        off = fn;
      });
    return () => off?.();
  }, []);

  // Look for a new version shortly after start and then every 6 hours. Failures stay quiet here;
  // the Settings button reports them.
  useEffect(() => {
    void getVersion().then(setVersion).catch(() => undefined);
    const check = () => void api.checkForUpdate().then(setUpdate).catch(() => undefined);
    const first = window.setTimeout(check, 15_000);
    const every = window.setInterval(check, 6 * 60 * 60 * 1000);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(every);
    };
  }, []);

  async function handleCheckUpdate() {
    setUpdateBusy(true);
    setUpdateNote("Checking for updates...");
    try {
      const found = await api.checkForUpdate();
      setUpdate(found);
      setUpdateNote(found ? `Version ${found.version} is available.` : "WireLink is up to date.");
    } catch (e) {
      setUpdateNote(String(e));
    } finally {
      setUpdateBusy(false);
    }
  }

  async function handleInstallUpdate() {
    setUpdateBusy(true);
    setStatusMessage("Downloading the update. WireLink will restart when it is installed.");
    try {
      await api.installUpdate();
    } catch (e) {
      setStatusMessage(String(e));
      setUpdateBusy(false);
    }
  }

  async function pasteIntoDraft() {
    try {
      setDraft(await navigator.clipboard.readText());
    } catch {
      setStatusMessage("The clipboard could not be read. Paste into the box with Ctrl+V instead.");
    }
  }

  async function sendDraft() {
    if (!selectedPeer || !draft.trim()) return;
    setStatusMessage("");
    setTextBusy(true);
    try {
      await api.sendText(selectedPeer.device_id, draft);
      setDraft("");
      setStatusMessage(`Text delivered to ${selectedPeer.device_name}.`);
    } catch (e) {
      setStatusMessage(`Text not sent: ${String(e)}`);
    } finally {
      setTextBusy(false);
    }
  }

  async function answerIncoming(req: IncomingRequest, accept: boolean) {
    setIncoming((q) => q.filter((x) => x.request_id !== req.request_id));
    try {
      await api.respondIncoming(req.request_id, accept);
    } catch (e) {
      setStatusMessage(String(e));
    }
  }

  // Enter accepts and Esc declines the prompt that is on screen.
  const currentPrompt = incoming[0] ?? null;
  useEffect(() => {
    if (!currentPrompt) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Enter") void answerIncoming(currentPrompt, true);
      if (e.key === "Escape") void answerIncoming(currentPrompt, false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [currentPrompt?.request_id]);

  async function refreshAll() {
    try {
      const [d, p, t, c] = await Promise.all([
        api.getDiagnostics(),
        api.getPeers(),
        api.getTransfers(),
        api.getConfig(),
      ]);
      setDiag(d);
      setPeers(p);
      if (!selectedPeerId && p[0]) setSelectedPeerId(p[0].device_id);
      setTransfers(t);
      setConfig(c);
    } catch (e) {
      setStatusMessage(String(e));
    }
  }

  async function loadRemoteDir(peerId: string, path: string) {
    setBrowseLoading(true);
    try {
      const list = await api.browseRemoteDir(peerId, path);
      setEntries(list);
      setStatusMessage("");
    } catch (e) {
      setStatusMessage(`Browse failed: ${String(e)}`);
    } finally {
      setBrowseLoading(false);
    }
  }

  async function handleFixAdapter(adapterName: string) {
    setStatusMessage(`Waiting for the Windows approval prompt to switch ${adapterName} to automatic IP...`);
    try {
      const msg = await api.fixAdapterIp(adapterName);
      setStatusMessage(msg);
    } catch (e) {
      setStatusMessage(`Could not change ${adapterName}: ${String(e)}`);
    }
  }

  async function handleStartPairing(peerId: string) {
    try {
      const info = await api.requestPairingInfo(peerId);
      setPairingPrompt(info);
    } catch (e) {
      setStatusMessage(`Pairing failed: ${String(e)}`);
    }
  }

  async function handlePickAndSend(targetSubdir = "") {
    if (!selectedPeer) return;
    const selected = await open({
      multiple: true,
      directory: false,
      title: "Select files to send over cable",
    });
    if (!selected) return;
    const paths = Array.isArray(selected) ? selected : [selected];
    try {
      await api.sendPaths(selectedPeer.device_id, paths, targetSubdir);
      setStatusMessage(`Queued ${paths.length} file(s) to ${selectedPeer.device_name}`);
      if (tab !== "transfer") setTab("transfer");
    } catch (e) {
      setStatusMessage(`Send failed: ${String(e)}`);
    }
  }

  async function handlePickAndSendFolder(targetSubdir = "") {
    if (!selectedPeer) return;
    const selected = await open({
      multiple: false,
      directory: true,
      title: "Select folder to send recursively over cable",
    });
    if (!selected || Array.isArray(selected)) return;
    try {
      const jobs = await api.sendPaths(selectedPeer.device_id, [selected], targetSubdir);
      setStatusMessage(`Queued ${jobs.length} file(s) from the folder for ${selectedPeer.device_name}`);
      if (tab !== "transfer") setTab("transfer");
    } catch (e) {
      setStatusMessage(`Folder send failed: ${String(e)}`);
    }
  }

  async function handlePull(entry: RemoteEntry) {
    if (!selectedPeer) return;
    try {
      if (entry.is_dir) {
        await api.pullRemoteFolder(selectedPeer.device_id, entry.relative_path);
        setStatusMessage(`Downloaded folder ${entry.name}`);
      } else {
        await api.pullRemoteFile(selectedPeer.device_id, entry.relative_path);
        setStatusMessage(`Downloaded ${entry.name}`);
      }
      setTab("transfer");
    } catch (e) {
      setStatusMessage(
        String(e).includes("Cancelled") ? "Download stopped." : `Download failed: ${String(e)}`,
      );
    }
  }

  async function handleCreateDir() {
    if (!selectedPeer || !newDirName.trim()) return;
    const fullPath = remotePath ? `${remotePath}/${newDirName.trim()}` : newDirName.trim();
    try {
      await api.createRemoteDir(selectedPeer.device_id, fullPath);
      setNewDirName("");
      await loadRemoteDir(selectedPeer.device_id, remotePath);
    } catch (e) {
      setStatusMessage(`Mkdir failed: ${String(e)}`);
    }
  }

  async function handleOptimize(ifaceName: string) {
    try {
      const notes = await api.applyPrivilegeOptimizations(ifaceName);
      setStatusMessage(notes.join(" | "));
      await refreshAll();
    } catch (e) {
      setStatusMessage(`Optimization error: ${String(e)}`);
    }
  }

  async function handleSaveConfig() {
    if (!config) return;
    try {
      const saved = await api.saveConfig(config);
      setConfig(saved);
      setStatusMessage("Configuration saved.");
      await refreshAll();
    } catch (e) {
      setStatusMessage(`Save failed: ${String(e)}`);
    }
  }

  const cableBadgeClass =
    diag?.status === "ready"
      ? "badge ok"
      : diag?.status === "waiting_for_ip"
      ? "badge warn"
      : "badge err";

  return (
    <div className="app-shell">
      <header className="topbar">
        <div className="brand">
          <LogoMark size={24} />
          <span>WireLink</span>
          <span className="badge neutral">Cable-Only · TLS 1.3 · BLAKE3</span>
        </div>
        <div className="row">
          <span className={cableBadgeClass}>
            {diag?.status === "ready" ? <CheckCircle2 size={13} /> : <AlertTriangle size={13} />}
            {diag?.headline ?? "Scanning wired interfaces..."}
          </span>
          {diag && (
            <span className={`badge ${diag.is_elevated ? "ok" : "warn"}`}>
              <ShieldCheck size={13} />
              {diag.is_elevated ? "Elevated (Dev/Pro)" : "Unelevated (Commercial)"}
            </span>
          )}
          <div className="theme-switch" role="group" aria-label="Theme">
            {(
              [
                ["system", "Match system", Monitor],
                ["light", "Light", Sun],
                ["dark", "Dark", Moon],
              ] as const
            ).map(([value, label, Icon]) => (
              <button
                key={value}
                className={theme === value ? "active" : ""}
                title={label}
                aria-label={label}
                aria-pressed={theme === value}
                onClick={() => {
                  setTheme(value);
                  saveAndApply(value, accent);
                }}
              >
                <Icon size={14} />
              </button>
            ))}
          </div>
          <button className="btn" onClick={() => void refreshAll()}>
            <RefreshCw size={14} />
          </button>
        </div>
      </header>

      <div className="workspace">
        <aside className="sidebar">
          <nav className="nav-tabs">
            <button
              className={`nav-btn ${tab === "transfer" ? "active" : ""}`}
              onClick={() => setTab("transfer")}
            >
              <ArrowLeftRight size={16} /> Transfer Queue
            </button>
            <button
              className={`nav-btn ${tab === "browse" ? "active" : ""}`}
              onClick={() => setTab("browse")}
            >
              <HardDrive size={16} /> Browse Remote PC
            </button>
            <button
              className={`nav-btn ${tab === "history" ? "active" : ""}`}
              onClick={() => setTab("history")}
            >
              <HistoryIcon size={16} /> History
            </button>
            <button
              className={`nav-btn ${tab === "diagnostics" ? "active" : ""}`}
              onClick={() => setTab("diagnostics")}
            >
              <Cable size={16} /> Cable Diagnostics
            </button>
            <button
              className={`nav-btn ${tab === "settings" ? "active" : ""}`}
              onClick={() => setTab("settings")}
            >
              <Settings size={16} /> Settings
            </button>
          </nav>

          <div>
            <div className="section-label">Connected Cable Peers ({peers.length})</div>
            {peers.length === 0 ? (
              <Loader
                compact
                label="Looking for another PC..."
                hint="Plug in a USB4/Thunderbolt cable or Ethernet/USB–RJ45 cable and open WireLink on both computers."
              />
            ) : (
              peers.map((peer) => (
                <div
                  key={peer.device_id}
                  className={`peer-card ${selectedPeer?.device_id === peer.device_id ? "selected" : ""}`}
                  onClick={() => {
                    setSelectedPeerId(peer.device_id);
                    setRemotePath("");
                  }}
                >
                  <div className="peer-header">
                    <span>{peer.device_name}</span>
                    <span className={`badge ${peer.trusted ? "ok" : "warn"}`}>
                      {peer.trusted ? "Trusted" : "Pair"}
                    </span>
                  </div>
                  <div className="peer-meta">
                    {peer.os} · {cableLabel(peer.cable_kind)}
                  </div>
                  <div className="peer-meta mono">{peer.ip}</div>
                  {peer.reachability === "reachable" && (
                    <div className="peer-meta" style={{ color: "var(--green)" }}>Link OK</div>
                  )}
                  {(() => {
                    const hint = reachabilityHint(peer);
                    return hint ? (
                      <div className="peer-warning">
                        <strong>{hint.title}</strong>
                        <ul>
                          {hint.steps.map((t) => (
                            <li key={t}>{t}</li>
                          ))}
                        </ul>
                      </div>
                    ) : null;
                  })()}
                  {(() => {
                    const adapter = adapterNeedingAutoIp(peer, diag);
                    return adapter ? (
                      <button
                        className="btn primary"
                        style={{ marginTop: 8, width: "100%", justifyContent: "center" }}
                        onClick={(e) => {
                          e.stopPropagation();
                          void handleFixAdapter(adapter);
                        }}
                      >
                        Fix: set {adapter} to automatic IP
                      </button>
                    ) : null;
                  })()}
                  {!peer.trusted && (
                    <button
                      className="btn primary"
                      style={{ marginTop: 8, width: "100%", justifyContent: "center" }}
                      onClick={(e) => {
                        e.stopPropagation();
                        void handleStartPairing(peer.device_id);
                      }}
                    >
                      Pair (6-Digit PIN)
                    </button>
                  )}
                </div>
              ))
            )}
          </div>
        </aside>

        <main className="main-panel">
          {update && (
            <div className="card" style={{ padding: "10px 14px", borderColor: "var(--green)" }}>
              <div className="row-between">
                <span>
                  <strong>WireLink {update.version}</strong> is available (you have {update.current}).
                </span>
                <div className="row">
                  <button className="btn primary" disabled={updateBusy} onClick={() => void handleInstallUpdate()}>
                    Install and restart
                  </button>
                  <button className="btn" onClick={() => setUpdate(null)}>
                    Later
                  </button>
                </div>
              </div>
            </div>
          )}

          {statusMessage && (
            <div className="card" style={{ padding: "10px 14px", borderColor: "var(--accent)" }}>
              <div className="row-between">
                <span>{statusMessage}</span>
                <button className="btn" style={{ padding: "2px 6px" }} onClick={() => setStatusMessage("")}>
                  <X size={13} />
                </button>
              </div>
            </div>
          )}

          {tab === "transfer" && (
            <>
              <div className="card">
                <div className={`dropzone ${dragging ? "dragging" : ""}`}>
                  <Upload size={26} color="var(--accent)" />
                  <div style={{ color: "var(--text)", fontWeight: 500 }}>
                    {selectedPeer
                      ? `Send directly to ${selectedPeer.device_name} (${cableLabel(selectedPeer.cable_kind)})`
                      : "Connect a peer over USB4/Thunderbolt or Ethernet to start transferring"}
                  </div>
                  <div style={{ fontSize: 12 }}>
                    Drag files or folders here, or use the buttons. The other PC is asked once per send.
                  </div>
                  <div className="row">
                    <button
                      className="btn primary"
                      disabled={!selectedPeer || !selectedPeer.trusted}
                      onClick={() => void handlePickAndSend("")}
                    >
                      <Send size={14} /> Send Files
                    </button>
                    <button
                      className="btn"
                      disabled={!selectedPeer || !selectedPeer.trusted}
                      onClick={() => void handlePickAndSendFolder("")}
                    >
                      <FolderUp size={14} /> Send Folder
                    </button>
                  </div>
                </div>
              </div>

              <div className="card">
                <div className="card-header">
                  <div className="card-title">Send text or clipboard</div>
                  <button className="btn" onClick={() => void pasteIntoDraft()}>
                    Paste clipboard
                  </button>
                </div>
                <textarea
                  className="input"
                  rows={3}
                  style={{ width: "100%", resize: "vertical" }}
                  placeholder="Type or paste text to send to the other PC..."
                  value={draft}
                  onChange={(e) => setDraft(e.target.value)}
                />
                <div className="row" style={{ marginTop: 8 }}>
                  <button
                    className="btn primary"
                    disabled={!selectedPeer?.trusted || !draft.trim() || textBusy}
                    onClick={() => void sendDraft()}
                  >
                    <Send size={14} /> Send text
                  </button>
                  {textBusy && (
                    <Loader
                      compact
                      label={`Waiting for ${selectedPeer?.device_name ?? "the other PC"} to accept...`}
                    />
                  )}
                </div>
              </div>

              {texts.length > 0 && (
                <div className="card">
                  <div className="card-header">
                    <div className="card-title">Received text</div>
                    <button className="btn" onClick={() => setTexts([])}>
                      Clear
                    </button>
                  </div>
                  {texts.map((t) => (
                    <div key={t.id} className="transfer-row">
                      <div className="row-between">
                        <span className="muted">
                          From {t.peer_name} · {formatWhen(t.received_epoch)}
                        </span>
                        <button
                          className="btn"
                          style={{ padding: "2px 8px" }}
                          onClick={() => void navigator.clipboard.writeText(t.text).then(() => setStatusMessage("Copied."))}
                        >
                          Copy
                        </button>
                      </div>
                      <div style={{ whiteSpace: "pre-wrap", wordBreak: "break-word" }}>{t.text}</div>
                    </div>
                  ))}
                </div>
              )}

              <div className="card">
                <div className="card-header">
                  <div className="card-title">Active & Recent Transfers</div>
                  <span className="muted">{transfers.length} job(s)</span>
                </div>
                {transfers.length === 0 ? (
                  <div className="empty-state">No transfers yet.</div>
                ) : (
                  transfers.map((job) => {
                    const pct =
                      job.total_bytes > 0
                        ? Math.min(100, (job.transferred_bytes / job.total_bytes) * 100)
                        : 0;
                    const fillClass =
                      job.status === "completed"
                        ? "progress-fill done"
                        : job.status === "failed" || job.status === "cancelled"
                        ? "progress-fill fail"
                        : job.status === "paused"
                        ? "progress-fill paused"
                        : "progress-fill";
                    return (
                      <div key={job.id} className="transfer-row">
                        <div className="row-between">
                          <strong>
                            {job.direction === "send" ? "↑" : "↓"} {job.file_name}
                          </strong>
                          <div className="row">
                            <span className="muted mono">
                              {formatBytes(job.transferred_bytes)} / {formatBytes(job.total_bytes)}
                            </span>
                            {job.speed_bytes_per_sec > 0 && (
                              <span className="badge neutral">
                                {formatBytes(job.speed_bytes_per_sec)}/s
                              </span>
                            )}
                            <span className="badge neutral">{STATUS_LABEL[job.status] ?? job.status}</span>
                            {job.can_resume && PAUSABLE.has(job.status) && (
                              <button
                                className="btn"
                                style={{ padding: "2px 8px" }}
                                title="Stop for now; the partial file is kept"
                                onClick={() =>
                                  void api.pauseTransfer(job.id).catch((e) => setStatusMessage(String(e)))
                                }
                              >
                                <Pause size={12} /> Pause
                              </button>
                            )}
                            {job.can_resume &&
                              ["paused", "failed", "cancelled", "declined"].includes(job.status) && (
                                <button
                                  className="btn"
                                  style={{ padding: "2px 8px" }}
                                  onClick={() =>
                                    void api.retryTransfer(job.id).catch((e) => setStatusMessage(String(e)))
                                  }
                                >
                                  {job.status === "paused" ? (
                                    <>
                                      <Play size={12} /> Resume
                                    </>
                                  ) : (
                                    "Retry"
                                  )}
                                </button>
                              )}
                            {CANCELLABLE.has(job.status) && (
                              <button
                                className="btn danger"
                                style={{ padding: "2px 8px" }}
                                onClick={() => void api.cancelTransfer(job.id)}
                              >
                                Cancel
                              </button>
                            )}
                          </div>
                        </div>
                        {job.status === "awaiting_approval" ? (
                          <Loader compact label={`Waiting for ${job.peer_name} to accept...`} />
                        ) : (
                          <div className="progress-track">
                            <div className={fillClass} style={{ width: `${pct}%` }} />
                          </div>
                        )}
                        {job.blake3_hex && (
                          <div className="mono muted">BLAKE3: {job.blake3_hex.slice(0, 24)}…</div>
                        )}
                        {job.saved_path && job.direction === "receive" && job.status === "completed" && (
                          <div className="mono muted">Saved to {job.saved_path}</div>
                        )}
                        {job.error && (
                          <div style={{ color: "var(--red)", fontSize: 12 }}>{job.error}</div>
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            </>
          )}

          {tab === "browse" && (
            <div className="card">
              <div className="card-header">
                <div>
                  <div className="card-title">
                    Remote Shared Folder {selectedPeer ? `— ${selectedPeer.device_name}` : ""}
                  </div>
                  <div className="mono muted">/{remotePath || ""}</div>
                </div>
                <div className="row">
                  <button
                    className="btn"
                    disabled={!remotePath}
                    onClick={() => {
                      const parts = remotePath.split("/").filter(Boolean);
                      parts.pop();
                      setRemotePath(parts.join("/"));
                    }}
                  >
                    Up
                  </button>
                  <button
                    className="btn"
                    disabled={!selectedPeer?.trusted}
                    onClick={() => selectedPeer && void loadRemoteDir(selectedPeer.device_id, remotePath)}
                  >
                    <RefreshCw size={13} /> Refresh
                  </button>
                  <button
                    className="btn primary"
                    disabled={!selectedPeer?.trusted}
                    onClick={() => void handlePickAndSend(remotePath)}
                  >
                    <Upload size={13} /> Upload Files
                  </button>
                  <button
                    className="btn"
                    disabled={!selectedPeer?.trusted}
                    onClick={() => void handlePickAndSendFolder(remotePath)}
                  >
                    <FolderUp size={13} /> Upload Folder
                  </button>
                </div>
              </div>

              {!selectedPeer?.trusted ? (
                <div className="empty-state">Select and pair a connected cable peer to browse its shared folder.</div>
              ) : (
                <>
                  <div className="row" style={{ marginBottom: 12 }}>
                    <input
                      className="input"
                      placeholder="New folder name..."
                      value={newDirName}
                      onChange={(e) => setNewDirName(e.target.value)}
                    />
                    <button className="btn" onClick={() => void handleCreateDir()}>
                      <FolderPlus size={14} /> Create Folder
                    </button>
                  </div>
                  {browseLoading && entries.length === 0 && (
                    <Loader label={`Opening ${selectedPeer?.device_name ?? "the other PC"}'s folder...`} />
                  )}
                  <table className="table">
                    <thead>
                      <tr>
                        <th>Name</th>
                        <th>Size</th>
                        <th style={{ width: 180 }}>Action</th>
                      </tr>
                    </thead>
                    <tbody>
                      {entries.length === 0 ? (
                        <tr>
                          <td colSpan={3} className="muted">
                            {browseLoading ? "" : "Folder is empty."}
                          </td>
                        </tr>
                      ) : (
                        entries.map((entry) => (
                          <tr key={entry.relative_path}>
                            <td>
                              <div
                                className="row"
                                style={{ cursor: entry.is_dir ? "pointer" : "default" }}
                                onClick={() => entry.is_dir && setRemotePath(entry.relative_path)}
                              >
                                {entry.is_dir ? (
                                  <Folder size={15} color="var(--accent)" />
                                ) : (
                                  <FileIcon size={15} color="var(--muted)" />
                                )}
                                <span>{entry.name}</span>
                              </div>
                            </td>
                            <td className="mono muted">
                              {entry.is_dir ? "Folder" : formatBytes(entry.size)}
                            </td>
                            <td>
                              <div className="row">
                                {entry.is_dir && (
                                  <button className="btn" onClick={() => setRemotePath(entry.relative_path)}>
                                    Open
                                  </button>
                                )}
                                <button className="btn primary" onClick={() => void handlePull(entry)}>
                                  <Download size={13} /> Pull
                                </button>
                              </div>
                            </td>
                          </tr>
                        ))
                      )}
                    </tbody>
                  </table>
                </>
              )}
            </div>
          )}

          {tab === "history" && (
            <div className="card">
              <div className="card-header">
                <div className="card-title">Transfer History</div>
                <button
                  className="btn danger"
                  disabled={history.length === 0}
                  onClick={() => void api.clearHistory().then(() => setHistory([]))}
                >
                  Clear history
                </button>
              </div>
              {config && !config.history_enabled && (
                <p className="muted" style={{ marginBottom: 12 }}>
                  History is turned off in Settings. New transfers are not being recorded.
                </p>
              )}
              {history.length === 0 ? (
                <div className="empty-state">No finished transfers yet.</div>
              ) : (
                <table className="table">
                  <thead>
                    <tr>
                      <th>File</th>
                      <th>PC</th>
                      <th>Size</th>
                      <th>Result</th>
                      <th>When</th>
                    </tr>
                  </thead>
                  <tbody>
                    {history.map((h) => (
                      <tr key={h.id}>
                        <td>
                          {h.direction === "send" ? "↑" : "↓"} {h.file_name}
                          {h.saved_path && h.direction === "receive" && (
                            <div className="mono muted" style={{ fontSize: 11 }}>{h.saved_path}</div>
                          )}
                        </td>
                        <td>{h.peer_name}</td>
                        <td className="mono muted">{formatBytes(h.total_bytes)}</td>
                        <td>
                          <span className={`badge ${h.status === "completed" ? "ok" : h.status === "skipped" ? "neutral" : "warn"}`}>
                            {STATUS_LABEL[h.status] ?? h.status}
                          </span>
                          {h.error && <div style={{ color: "var(--red)", fontSize: 11 }}>{h.error}</div>}
                        </td>
                        <td className="muted">{formatWhen(h.finished_epoch)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>
          )}

          {tab === "diagnostics" && (
            <div className="card">
              <div className="card-header">
                <div className="card-title">Cable-Only Interface Diagnostics</div>
                <button className="btn" onClick={() => void refreshAll()}>
                  <RefreshCw size={13} /> Re-scan
                </button>
              </div>
              {diag && (
                <>
                  <p style={{ marginBottom: 12 }}>
                    <strong>{diag.headline}</strong>
                  </p>
                  {diag.recommendations.length > 0 && (
                    <ul style={{ paddingLeft: 20, marginBottom: 16, color: "var(--muted)" }}>
                      {diag.recommendations.map((rec, i) => (
                        <li key={i} style={{ marginBottom: 4 }}>
                          {rec}
                        </li>
                      ))}
                    </ul>
                  )}
                  <table className="table">
                    <thead>
                      <tr>
                        <th>Interface</th>
                        <th>Type</th>
                        <th>IP / Mask</th>
                        <th>MTU</th>
                        <th>Binding</th>
                        <th>Action</th>
                      </tr>
                    </thead>
                    <tbody>
                      {diag.active_interfaces.length === 0 ? (
                        <tr>
                          <td colSpan={6} className="muted">
                            No wired cable interfaces detected. If using USB-C, make sure both laptops support USB4/Thunderbolt and the cable is rated 40 Gbps+ (not charging-only).
                          </td>
                        </tr>
                      ) : (
                        diag.active_interfaces.map((iface) => (
                          <tr key={`${iface.name}-${iface.ip}`}>
                            <td className="mono">{iface.name}</td>
                            <td>{cableLabel(iface.kind)}</td>
                            <td className="mono">{iface.ip} / {iface.netmask}</td>
                            <td className="mono">{iface.mtu ?? "—"}</td>
                            <td>
                              <span className={`badge ${iface.eligible_for_binding ? "ok" : "warn"}`}>
                                {iface.eligible_for_binding ? "Bound" : "Skipped"}
                              </span>
                            </td>
                            <td>
                              <button
                                className="btn"
                                onClick={() => void handleOptimize(iface.name)}
                              >
                                Auto-Tune
                              </button>
                            </td>
                          </tr>
                        ))
                      )}
                    </tbody>
                  </table>
                </>
              )}
            </div>
          )}

          {tab === "settings" && config && (
            <div className="card">
              <div className="card-header">
                <div className="card-title">WireLink Settings & Privilege Mode</div>
              </div>
              <div className="field">
                <label>Appearance</label>
                <div className="row">
                  <select
                    className="input"
                    value={accent}
                    onChange={(e) => {
                      const a = e.target.value as AccentChoice;
                      setAccent(a);
                      saveAndApply(theme, a);
                    }}
                  >
                    <option value="sky">Blue accent</option>
                    <option value="green">Green accent</option>
                    <option value="violet">Violet accent</option>
                    <option value="orange">Orange accent</option>
                  </select>
                </div>
              </div>
              <div className="field">
                <label>Device Name</label>
                <input
                  className="input"
                  value={config.device_name}
                  onChange={(e) => setConfig({ ...config, device_name: e.target.value })}
                />
              </div>
              <div className="field">
                <label>Shared Folder (exposed to trusted peers in Browse tab)</label>
                <input
                  className="input mono"
                  value={config.shared_dir}
                  onChange={(e) => setConfig({ ...config, shared_dir: e.target.value })}
                />
              </div>
              <div className="field">
                <label>Download Folder (incoming transfers & .wirelink.part resumes)</label>
                <input
                  className="input mono"
                  value={config.download_dir}
                  onChange={(e) => setConfig({ ...config, download_dir: e.target.value })}
                />
              </div>
              <div className="field">
                <label>Target USB4 / Thunderbolt MTU</label>
                <input
                  className="input mono"
                  type="number"
                  value={config.target_usb4_mtu}
                  onChange={(e) =>
                    setConfig({ ...config, target_usb4_mtu: Number(e.target.value) || 9000 })
                  }
                />
              </div>
              <div className="field">
                <label className="row" style={{ cursor: "pointer", color: "var(--text)" }}>
                  <input
                    type="checkbox"
                    checked={config.auto_accept}
                    onChange={(e) => setConfig({ ...config, auto_accept: e.target.checked })}
                  />
                  Auto-accept files from paired PCs (otherwise you are asked each time)
                </label>
              </div>
              <div className="field">
                <label className="row" style={{ cursor: "pointer", color: "var(--text)" }}>
                  <input
                    type="checkbox"
                    checked={config.notifications}
                    onChange={(e) => setConfig({ ...config, notifications: e.target.checked })}
                  />
                  Show desktop notifications for incoming files and text
                </label>
              </div>
              <div className="field">
                <label className="row" style={{ cursor: "pointer", color: "var(--text)" }}>
                  <input
                    type="checkbox"
                    checked={config.close_to_tray}
                    onChange={(e) => setConfig({ ...config, close_to_tray: e.target.checked })}
                  />
                  Closing the window keeps WireLink running in the tray (so files can still arrive)
                </label>
              </div>
              <div className="field">
                <label className="row" style={{ cursor: "pointer", color: "var(--text)" }}>
                  <input
                    type="checkbox"
                    checked={config.start_with_windows}
                    onChange={(e) => setConfig({ ...config, start_with_windows: e.target.checked })}
                  />
                  Start WireLink with Windows (hidden in the tray)
                </label>
              </div>
              <div className="field">
                <label>If a file with the same name already exists</label>
                <select
                  className="input"
                  value={config.duplicate_policy}
                  onChange={(e) =>
                    setConfig({ ...config, duplicate_policy: e.target.value as DuplicatePolicy })
                  }
                >
                  <option value="rename">Keep both (add a number to the new file)</option>
                  <option value="replace">Replace the old file</option>
                  <option value="skip">Skip the new file</option>
                </select>
              </div>
              <div className="field">
                <label className="row" style={{ cursor: "pointer", color: "var(--text)" }}>
                  <input
                    type="checkbox"
                    checked={config.history_enabled}
                    onChange={(e) => setConfig({ ...config, history_enabled: e.target.checked })}
                  />
                  Keep a history of finished transfers
                </label>
              </div>
              <div className="field">
                <label className="row" style={{ cursor: "pointer", color: "var(--text)" }}>
                  <input
                    type="checkbox"
                    checked={config.elevated_mode}
                    onChange={(e) => setConfig({ ...config, elevated_mode: e.target.checked })}
                  />
                  Elevated Mode (Dev/Pro): auto-apply MTU 9000, Windows Firewall rule & Linux thunderbolt-net. Turn off for unelevated commercial mode.
                </label>
              </div>
              <button className="btn primary" onClick={() => void handleSaveConfig()}>
                Save Settings
              </button>
              <div className="field" style={{ marginTop: 20 }}>
                <label>Updates{version ? ` (this is version ${version})` : ""}</label>
                <div className="row">
                  <button className="btn" disabled={updateBusy} onClick={() => void handleCheckUpdate()}>
                    <RefreshCw size={13} /> Check for updates
                  </button>
                  {update && (
                    <button className="btn primary" disabled={updateBusy} onClick={() => void handleInstallUpdate()}>
                      Install {update.version} and restart
                    </button>
                  )}
                </div>
                {updateNote && (
                  <div style={{ marginTop: 8, fontSize: 13, color: "var(--text)" }}>{updateNote}</div>
                )}
              </div>
            </div>
          )}
        </main>
      </div>

      {!splashGone && (
        <div className={`splash ${booted ? "leaving" : ""}`}>
          <Loader label="Starting WireLink" hint="Scanning the cable for another computer..." />
        </div>
      )}

      {currentPrompt && (
        <div className="modal-backdrop">
          <div className="modal">
            <h3 style={{ marginBottom: 8 }}>
              {currentPrompt.kind === "text" ? "Incoming text" : "Incoming files"}
            </h3>
            <p style={{ marginBottom: 6 }}>
              <strong>{currentPrompt.peer_name}</strong> wants to send you{" "}
              {currentPrompt.kind === "text" ? "a message: " : ""}
              <strong>{currentPrompt.label}</strong>
            </p>
            <p className="muted" style={{ marginBottom: 14 }}>
              {currentPrompt.kind === "text"
                ? formatBytes(currentPrompt.total_bytes)
                : `${currentPrompt.file_count} file${currentPrompt.file_count === 1 ? "" : "s"} · ${formatBytes(currentPrompt.total_bytes)}`}
              {incoming.length > 1 ? ` · ${incoming.length - 1} more waiting` : ""}
            </p>
            <div className="row-between">
              <button className="btn" onClick={() => void answerIncoming(currentPrompt, false)}>
                Decline (Esc)
              </button>
              <button className="btn primary" onClick={() => void answerIncoming(currentPrompt, true)}>
                Accept (Enter)
              </button>
            </div>
          </div>
        </div>
      )}

      {pairingPrompt && (
        <div className="modal-backdrop">
          <div className="modal">
            <h3 style={{ marginBottom: 8 }}>Pair New Cable Peer</h3>
            <p className="muted" style={{ marginBottom: 12 }}>
              <strong>{pairingPrompt.peer_name}</strong> ({pairingPrompt.ip}) — confirm this 6-digit PIN matches the other computer:
            </p>
            <p className="muted" style={{ marginBottom: 12, fontSize: 12 }}>
              Do the same on the other computer. Both computers must trust each other before files can move.
            </p>
            <div className="card" style={{ marginBottom: 14, textAlign: "center" }}>
              <div style={{ fontSize: 28, fontWeight: 700, letterSpacing: "0.2em" }}>
                {pairingPrompt.pin}
              </div>
              <div className="mono muted" style={{ marginTop: 6 }}>
                SHA-256: {pairingPrompt.fingerprint_short}…
              </div>
            </div>
            <div className="row-between">
              <button className="btn" onClick={() => setPairingPrompt(null)}>
                Reject
              </button>
              <button
                className="btn primary"
                onClick={() => {
                  void api
                    .trustPeer(pairingPrompt.peer_id, pairingPrompt.fingerprint_sha256)
                    .then(() => {
                      setPairingPrompt(null);
                      void refreshAll();
                    });
                }}
              >
                Confirm & Trust
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
