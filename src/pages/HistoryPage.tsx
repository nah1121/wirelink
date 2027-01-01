import { ArrowDown, ArrowUp, Copy, FolderOpen, SquareArrowOutUpRight } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { api } from "../api";
import { Button, Dialog, Empty } from "../components/ui";
import { bytes, count, files, when } from "../format";
import { here } from "../phone";
import { useApp } from "../state";
import type { HistoryEntry } from "../types";

const STEP = 200;
const RESULT: Record<string, string> = {
  completed: "", partial: "Some files missing", failed: "Failed", cancelled: "Cancelled", declined: "Not accepted", skipped: "Already there",
};

export function HistoryPage() {
  const { fail, say, settings, go, transfers } = useApp();
  const [list, setList] = useState<HistoryEntry[] | null>(null);
  const [query, setQuery] = useState("");
  const [limit, setLimit] = useState(STEP);
  const [asking, setAsking] = useState(false);
  const ended = transfers.filter((t) => t.finished_epoch > 0).length;
  useEffect(() => { api.history().then(setList, fail); }, [fail, ended]);

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (list ?? []).filter((h) => !q || `${h.file_name} ${h.peer_name} ${h.text ?? ""}`.toLowerCase().includes(q));
  }, [list, query]);

  return (
    <>
      <header className="page-head">
        <h1>History</h1>
        {!!list?.length && (
          <div className="row-actions">
            <input type="search" placeholder="Search history" aria-label="Search history" value={query} onChange={(e) => setQuery(e.target.value)} />
            <Button onClick={() => setAsking(true)}>Clear</Button>
          </div>
        )}
      </header>
      {!settings.history_enabled && (
        <div className="notice"><span>History is off, so new transfers are not listed here.</span><Button onClick={() => go("settings")}>Open Settings</Button></div>
      )}
      {list?.length === 0 && <Empty title="No history yet">Finished transfers are listed here. The list stays on {here}.</Empty>}
      {!!list?.length && shown.length === 0 && <Empty title={`Nothing matches “${query}”`} />}
      {shown.length > 0 && (
        <ul className="group history">
          {shown.slice(0, limit).map((h) => (
            <li key={h.id} className="row">
              <span className={`way small ${h.direction}`}>
                {h.direction === "send" ? <ArrowUp size={14} aria-label="Sent" /> : <ArrowDown size={14} aria-label="Received" />}
              </span>
              <div className="row-text">
                <span title={h.text ?? h.file_name}>{h.file_name}</span>
                <small>
                  {[
                    `${h.direction === "send" ? "to" : "from"} ${h.peer_name}`,
                    h.text === null && h.file_count > 1 && files(h.file_count),
                    h.text === null ? bytes(h.total_bytes) : "Text",
                    when(h.finished_epoch),
                  ].filter(Boolean).join(" · ")}
                </small>
                {h.error && h.status !== "completed" && <small className="tone bad">{h.error}</small>}
              </div>
              {RESULT[h.status] !== "" && <span className={`tone ${h.status === "cancelled" || h.status === "skipped" ? "" : "bad"}`}>{RESULT[h.status] ?? h.status}</span>}
              <div className="row-actions">
                {h.text !== null && <Button kind="quiet" icon={<Copy size={16} />} aria-label="Copy text" title="Copy text" onClick={() => navigator.clipboard.writeText(h.text!).then(() => say("Text copied."), fail)} />}
                {h.saved_path && (
                  <>
                    <Button kind="quiet" icon={<SquareArrowOutUpRight size={16} />} aria-label={`Open ${h.file_name}`} title="Open" onClick={() => api.openSaved(h.id, false).catch(fail)} />
                    <Button kind="quiet" icon={<FolderOpen size={16} />} aria-label={`Show ${h.file_name} in folder`} title="Show in folder" onClick={() => api.openSaved(h.id, true).catch(fail)} />
                  </>
                )}
              </div>
            </li>
          ))}
        </ul>
      )}
      {shown.length > limit && <Button onClick={() => setLimit(limit + STEP)}>Show more ({count(shown.length - limit)} left)</Button>}
      {asking && (
        <Dialog
          title="Clear the history?"
          onClose={() => setAsking(false)}
          actions={
            <>
              <Button data-autofocus onClick={() => setAsking(false)}>Keep</Button>
              <Button kind="danger" onClick={() => { setAsking(false); api.clearHistory().then(() => setList([]), fail); }}>Clear history</Button>
            </>
          }
        >
          <p>This removes the list, including received texts. Your files are not touched.</p>
        </Dialog>
      )}
    </>
  );
}
