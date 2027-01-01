import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, on } from "./api";
import { isPhone } from "./phone";
import type { Batch, Device, Diagnostics, IncomingRequest, PairingView, Peer, ReceivedText, Settings, UpdateInfo } from "./types";

export type Page = "transfer" | "files" | "computers" | "history" | "settings";

export interface Toast {
  id: number;
  text: string;
  bad: boolean;
}

/** The computer that Send and Browse act on. It never changes by itself once chosen. */
export interface TargetPc {
  id: string;
  name: string;
  os: string;
  online: boolean;
  peer: Peer | null;
}

interface App {
  version: string;
  os: string;
  settings: Settings;
  setSettings: (s: Settings) => void;
  devices: Device[];
  setDevices: (d: Device[]) => void;
  peers: Peer[];
  transfers: Batch[];
  requests: IncomingRequest[];
  dropRequest: (id: string) => void;
  texts: ReceivedText[];
  dropText: (id: string) => void;
  pairing: PairingView | null;
  closePairing: () => void;
  pair: (deviceId: string) => void;
  diag: Diagnostics | null;
  update: UpdateInfo | null;
  setUpdate: (u: UpdateInfo | null) => void;
  installing: boolean;
  setInstalling: (v: boolean) => void;
  targets: TargetPc[];
  target: TargetPc | null;
  setTarget: (id: string) => void;
  page: Page;
  go: (p: Page) => void;
  toasts: Toast[];
  dropToast: (id: number) => void;
  say: (text: string) => void;
  fail: (e: unknown) => void;
  /** Send to a computer, by default the chosen one, and show the result. */
  send: (paths: string[], to?: string) => Promise<void>;
  /** Chosen outside the window, waiting for a computer to send to. */
  outbox: string[];
  clearOutbox: () => void;
}

const Ctx = createContext<App | null>(null);

export function useApp(): App {
  const a = useContext(Ctx);
  if (!a) throw new Error("useApp outside of AppProvider");
  return a;
}

const TARGET_KEY = "wirelink.target";
let toastId = 0;

export function AppProvider({ children, splash }: { children: ReactNode; splash: (error: string | null) => ReactNode }) {
  const [ready, setReady] = useState(false);
  const [broken, setBroken] = useState<string | null>(null);
  const [about, setAbout] = useState({ version: "", os: "" });
  const [settings, setSettings] = useState<Settings | null>(null);
  const [devices, setDevices] = useState<Device[]>([]);
  const [peers, setPeers] = useState<Peer[]>([]);
  const [transfers, setTransfers] = useState<Batch[]>([]);
  const [requests, setRequests] = useState<IncomingRequest[]>([]);
  const [texts, setTexts] = useState<ReceivedText[]>([]);
  const [pairing, setPairing] = useState<PairingView | null>(null);
  const [diag, setDiag] = useState<Diagnostics | null>(null);
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [installing, setInstalling] = useState(false);
  const [chosen, setChosen] = useState(() => localStorage.getItem(TARGET_KEY) ?? "");
  const [page, go] = useState<Page>("transfer");
  const [toasts, setToasts] = useState<Toast[]>([]);
  const [outbox, setOutbox] = useState<string[]>([]);
  const closed = useRef(new Set<string>());
  const stopped = useRef("");

  const dropToast = useCallback((id: number) => setToasts((t) => t.filter((x) => x.id !== id)), []);
  const toast = useCallback((text: string, bad: boolean, stay = false) => {
    const id = ++toastId;
    setToasts((t) => [...t.filter((x) => x.text !== text), { id, text, bad }].slice(-4));
    if (!stay) window.setTimeout(() => dropToast(id), bad ? 12000 : 5000);
  }, [dropToast]);
  const say = useCallback((text: string) => toast(text, false), [toast]);
  const fail = useCallback((e: unknown) => toast(e instanceof Error ? e.message : String(e), true), [toast]);

  useEffect(() => {
    // Listen first, then load: nothing that happens in between can be missed.
    const chosen = () => void api.takeChosen().then((p) => p?.length && setOutbox((q) => [...new Set([...q, ...p])]), () => {});
    const offs = [
      on("outbox", chosen),
      on<Peer[]>("peers", setPeers),
      on<Device[]>("devices", setDevices),
      on<Batch[]>("transfers", setTransfers),
      on<Diagnostics>("diagnostics", setDiag),
      on<IncomingRequest>("incoming-request", (r) =>
        setRequests((q) => (q.some((x) => x.request_id === r.request_id) ? q : [...q, r]))),
      on<string>("incoming-closed", (id) => {
        closed.current.add(id);
        setRequests((q) => q.filter((x) => x.request_id !== id));
      }),
      on<ReceivedText>("text-received", (t) => setTexts((q) => [t, ...q.filter((x) => x.id !== t.id)])),
      on<PairingView>("pairing", (p) => {
        // Someone who stopped it here does not need to be told that it failed.
        if (stopped.current !== p.session_id || p.stage === "done") setPairing(p);
      }),
    ];
    api
      .snapshot()
      .then((s) => {
        setAbout({ version: s.version, os: s.os });
        setSettings(s.settings);
        setDevices(s.devices);
        setPeers(s.peers);
        setTransfers(s.transfers);
        setRequests((q) => [
          ...s.requests.filter((r) => !closed.current.has(r.request_id) && !q.some((x) => x.request_id === r.request_id)),
          ...q,
        ]);
        setTexts([...s.texts].reverse());
        setPairing((now) => now ?? s.pairing);
        // The window may still be hidden in the tray, so these stay until someone closes them.
        s.notes.forEach((n) => toast(n, true, true));
        setReady(true);
        chosen();
      })
      .catch((e) => setBroken(String(e)));
    api.diagnostics().then(setDiag).catch(() => {});
    return () => offs.forEach((f) => f());
  }, [toast]);

  useEffect(() => {
    if (isPhone) return;
    // Look for a new version soon after start and every 6 hours. Being offline is normal here, so
    // failures stay quiet; the button in Settings reports them.
    const check = () => void api.checkForUpdate().then((u) => u && setUpdate(u), () => {});
    const first = window.setTimeout(check, 15_000);
    const every = window.setInterval(check, 6 * 60 * 60 * 1000);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(every);
    };
  }, []);

  const targets = useMemo<TargetPc[]>(
    () =>
      devices.map((d) => {
        const peer = peers.find((p) => p.device_id === d.device_id && p.trusted && !p.identity_changed) ?? null;
        return { id: d.device_id, name: d.name || peer?.device_name || "Paired computer", os: d.os, online: !!peer, peer };
      }),
    [devices, peers],
  );
  const target = targets.find((t) => t.id === chosen) ?? null;

  useEffect(() => {
    // Pick one only when nothing valid is chosen; never jump to another computer on its own.
    if (ready && !target && targets.length > 0) setChosen((targets.find((t) => t.online) ?? targets[0]).id);
  }, [ready, target, targets]);

  const setTarget = useCallback((id: string) => {
    localStorage.setItem(TARGET_KEY, id);
    setChosen(id);
  }, []);

  const pair = useCallback((id: string) => void api.startPairing(id).catch(fail), [fail]);

  const send = useCallback(
    async (paths: string[], to = target?.id) => {
      if (paths.length === 0) return;
      if (!to) return fail("Pair a computer first.");
      try {
        await api.sendPaths(to, paths);
        go("transfer");
      } catch (e) {
        fail(e);
      }
    },
    [target, fail],
  );

  if (!ready || !settings) return <>{splash(broken)}</>;
  return (
    <Ctx.Provider
      value={{
        ...about, settings, setSettings, devices, setDevices, peers, transfers, requests, texts, pairing, diag, update, setUpdate, installing, setInstalling,
        targets, target, setTarget, page, go, toasts, dropToast, say, fail, pair, send, outbox, clearOutbox: () => setOutbox([]),
        dropRequest: (id) => setRequests((q) => q.filter((x) => x.request_id !== id)),
        dropText: (id) => setTexts((q) => q.filter((x) => x.id !== id)),
        closePairing: () => {
          stopped.current = pairing?.session_id ?? "";
          setPairing(null);
        },
      }}
    >
      {children}
    </Ctx.Provider>
  );
}
