import {
  ArrowDown, ArrowUp, ChevronDown, ChevronRight, FolderOpen, Pause, Play, RotateCw, SquareArrowOutUpRight, X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { bytes, count, files, timeLeft, when } from "../format";
import { here } from "../phone";
import { useApp } from "../state";
import type { Batch, FileItem } from "../types";
import { Button, Dialog } from "./ui";

const PAGE = 100;
const RUNNING = ["preparing", "queued", "awaiting_approval", "active", "waiting_for_peer", "paused"];

function status(b: Batch, autoResume: boolean): { text: string; tone: "" | "good" | "warn" | "bad" } {
  const send = b.direction === "send";
  const bad = b.files_failed + b.problem_count;
  switch (b.state) {
    case "preparing":
      return { text: `Reading files, ${count(b.file_count)} found`, tone: "" };
    case "queued":
      return { text: "Waiting for its turn", tone: "" };
    case "awaiting_approval":
      return { text: `Waiting for someone to accept on ${b.peer_name}`, tone: "warn" };
    case "active":
      return { text: b.eta_secs === null ? `${send ? "Sending" : "Receiving"}, working out the time left` : timeLeft(b.eta_secs), tone: "" };
    case "waiting_for_peer":
      if (b.local && b.done_bytes === 0 && b.files_done === 0) return { text: `Goes by itself when ${b.peer_name} is connected`, tone: "warn" };
      return { text: `Connection lost. ${send ? `Waiting for ${b.peer_name}.` : autoResume ? `Continues by itself when ${b.peer_name} is back.` : `You can resume it when ${b.peer_name} is back.`}`, tone: "warn" };
    case "paused":
      return { text: b.note ?? (b.stopped_by_peer ? `Paused on ${b.peer_name}` : "Paused"), tone: "warn" };
    case "completed":
      return {
        text: b.files_skipped > 0 && b.files_skipped === b.file_count ? "Already there, nothing copied"
          : `${send ? "Sent" : "Received"} ${when(b.finished_epoch).toLowerCase()}${b.files_skipped ? `, ${count(b.files_skipped)} already there` : ""}`,
        tone: "good",
      };
    case "partial":
      return { text: bad ? `${files(bad)} could not be copied` : "Not everything was copied", tone: "bad" };
    case "failed":
      return { text: b.note ?? "Failed", tone: "bad" };
    case "cancelled":
      return { text: b.stopped_by_peer ? `Cancelled on ${b.peer_name}` : "Cancelled", tone: "" };
    case "declined":
      return { text: b.note ?? `Not accepted on ${b.peer_name}`, tone: "bad" };
  }
}

export function TransferCard({ b }: { b: Batch }) {
  const { fail, settings } = useApp();
  const [open, setOpen] = useState(false);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const running = RUNNING.includes(b.state);
  const s = status(b, settings.auto_resume);
  const percent = b.total_bytes > 0 ? Math.min(100, (b.done_bytes / b.total_bytes) * 100) : b.state === "completed" ? 100 : 0;

  const act = (f: () => Promise<unknown>) => () => {
    setBusy(true);
    f().catch(fail).finally(() => setBusy(false));
  };
  const cancel = act(() => api.cancel(b.id));

  const amounts = [
    b.file_count > 1 && (running && b.state !== "preparing" ? `${count(b.files_done)} of ${files(b.file_count)}` : files(b.file_count)),
    running && b.done_bytes > 0 ? `${bytes(b.done_bytes)} of ${bytes(b.total_bytes)}` : bytes(b.total_bytes),
    b.state === "active" && b.speed > 0 && `${bytes(b.speed)}/s`,
  ].filter(Boolean).join(" · ");

  return (
    <li className={`card ${b.state}`}>
      <div className="card-main">
        <span className={`way ${b.direction}`} title={b.direction === "send" ? `Sent from ${here}` : `Received on ${here}`}>
          {b.direction === "send" ? <ArrowUp size={18} aria-label="Send" /> : <ArrowDown size={18} aria-label="Receive" />}
        </span>
        <div className="card-text">
          <div className="card-title">
            <strong title={b.label}>{b.label}</strong>
            <small>{b.direction === "send" ? "to" : "from"} {b.peer_name}</small>
          </div>
          <div className="card-line">
            <span className={`tone ${s.tone}`}>{s.text}</span>
            <span className="nums">{amounts}</span>
          </div>
          {running && (
            <div
              className={`bar ${b.state === "preparing" || b.state === "awaiting_approval" ? "idle" : ""}`}
              role="progressbar"
              aria-label={`${b.label} progress`}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.round(percent)}
            >
              <span style={{ width: `${percent}%` }} />
            </div>
          )}
          {b.state === "active" && b.file_count > 1 && <div className="now" title={b.current_file}>{b.current_file}</div>}
        </div>
        <div className="card-actions">
          {b.can_pause && <Button icon={<Pause size={16} />} title="Pause" disabled={busy} onClick={act(() => api.pause(b.id))}>Pause</Button>}
          {b.can_resume && <Button kind="primary" icon={<Play size={16} />} title="Resume" disabled={busy} onClick={act(() => api.resume(b.id))}>Resume</Button>}
          {b.can_retry && (
            <Button icon={<RotateCw size={16} />} title="Retry" disabled={busy} onClick={act(() => api.resume(b.id))}>
              {b.state === "partial" ? "Retry failed" : "Retry"}
            </Button>
          )}
          {!running && b.saved_path && (
            <>
              <Button icon={<SquareArrowOutUpRight size={16} />} title="Open" onClick={act(() => api.openSaved(b.id, false))}>Open</Button>
              <Button icon={<FolderOpen size={16} />} aria-label="Show in folder" title="Show in folder" onClick={act(() => api.openSaved(b.id, true))} />
            </>
          )}
          {running ? (
            <Button
              kind="quiet"
              icon={<X size={18} />}
              aria-label={`Cancel ${b.label}`}
              title="Cancel"
              disabled={busy}
              onClick={() => (b.done_bytes > 20e6 ? setAsking(true) : cancel())}
            />
          ) : (
            <Button kind="quiet" icon={<X size={18} />} aria-label={`Remove ${b.label} from the list`} title="Remove from list" onClick={act(() => api.removeTransfer(b.id))} />
          )}
        </div>
      </div>
      {(b.file_count > 1 || b.problem_count > 0) && b.state !== "preparing" && (
        <button type="button" className="more" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
          {b.state === "partial" ? "Show what was not copied" : "Show files"}
        </button>
      )}
      {open && <FileList b={b} />}
      {asking && (
        <Dialog
          title={`Cancel “${b.label}”?`}
          onClose={() => setAsking(false)}
          actions={
            <>
              <Button data-autofocus onClick={() => setAsking(false)}>Keep going</Button>
              <Button kind="danger" onClick={() => { setAsking(false); cancel(); }}>Cancel transfer</Button>
            </>
          }
        >
          <p>
            {bytes(b.done_bytes)} already copied. Files that arrived completely stay; the unfinished one is deleted.
            To stop for now and continue later, use Pause instead.
          </p>
        </Dialog>
      )}
    </li>
  );
}

function FileList({ b }: { b: Batch }) {
  const { fail } = useApp();
  const onlyFailed = b.state === "partial";
  const [limit, setLimit] = useState(PAGE);
  const [page, setPage] = useState<{ total: number; files: FileItem[] } | null>(null);
  const last = useRef({ at: 0, limit: 0, run: 0 });
  // Refresh as files finish, at most once per second, and at once when more should be shown.
  useEffect(() => {
    const load = async () => {
      const run = last.current.run + 1;
      last.current = { at: Date.now(), limit, run };
      const all: FileItem[] = [];
      let total = 0;
      for (let at = 0; at < limit; at += 500) {
        const p = await api.transferFiles(b.id, onlyFailed, at, Math.min(500, limit - at));
        all.push(...p.files);
        total = p.total;
        if (all.length >= total) break;
      }
      if (run === last.current.run) setPage({ total, files: all });
    };
    const wait = last.current.limit === limit ? last.current.at + 1000 - Date.now() : 0;
    const t = window.setTimeout(() => load().catch(fail), Math.max(0, wait));
    return () => window.clearTimeout(t);
  }, [b.id, b.files_done, b.files_failed, b.state, limit, onlyFailed]);

  if (!page) return null;
  return (
    <div className="file-list">
      <ul>
        {onlyFailed && b.problems.map((p) => <li key={p} className="failed"><span>{p}</span></li>)}
        {page.files.map((f) => (
          <li key={f.id} className={f.state}>
            <span title={f.rel}>{f.rel}</span>
            <small>
              {f.error ?? { queued: bytes(f.size), active: "Copying", done: f.is_dir ? "Folder" : bytes(f.size), failed: "Failed", skipped: "Already there" }[f.state]}
            </small>
          </li>
        ))}
      </ul>
      {page.files.length < page.total && (
        <Button kind="quiet" onClick={() => setLimit(limit + 400)}>Show more ({count(page.total - page.files.length)} left)</Button>
      )}
    </div>
  );
}
