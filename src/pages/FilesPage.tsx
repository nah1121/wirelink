import { ArrowDown, ArrowUp, ChevronRight, Download, File, Folder, FolderPlus, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api";
import { Loader } from "../components/Logo";
import { Button, Dialog, Empty } from "../components/ui";
import { bytes, count, files as nFiles, when } from "../format";
import { useApp } from "../state";
import type { RemoteEntry } from "../types";

type Key = "name" | "modified_epoch" | "size";
const STEP = 500;

export function FilesPage() {
  const { target, targets, setTarget, go, fail } = useApp();
  const [path, setPath] = useState("");
  const [entries, setEntries] = useState<RemoteEntry[] | null>(null);
  const [error, setError] = useState("");
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<{ key: Key; down: boolean }>({ key: "name", down: false });
  const [limit, setLimit] = useState(STEP);
  const [naming, setNaming] = useState(false);
  const request = useRef(0);
  const id = target?.id;
  const online = !!target?.online;

  const load = useCallback((to: string) => {
    if (!id) return;
    // Only the newest answer counts, however slowly older ones arrive.
    const mine = ++request.current;
    setPath(to);
    setEntries(null);
    setError("");
    setPicked(new Set());
    setQuery("");
    setLimit(STEP);
    api.browse(id, to).then(
      (l) => mine === request.current && setEntries(l),
      (e) => mine === request.current && setError(String(e)),
    );
  }, [id]);

  useEffect(() => {
    if (online) load("");
    else request.current++;
  }, [online, load]);

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    const l = (entries ?? []).filter((e) => !q || e.name.toLowerCase().includes(q));
    const dir = sort.down ? -1 : 1;
    return l.sort((a, b) => {
      if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1;
      const by = sort.key === "name" ? 0 : a[sort.key] - b[sort.key];
      return dir * (by || a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }));
    });
  }, [entries, query, sort]);

  if (!target) {
    return (
      <>
        <header className="page-head"><h1>Files</h1></header>
        <Empty title="No computer paired yet" action={<Button kind="primary" onClick={() => go("computers")}>Pair a computer</Button>}>
          After pairing you can open the other computer’s shared folder here.
        </Empty>
      </>
    );
  }

  const chosen = shown.filter((e) => picked.has(e.relative_path));
  const size = chosen.reduce((a, e) => a + e.size, 0);
  const download = async (items: RemoteEntry[]) => {
    try {
      await api.download(target.id, items);
      setPicked(new Set());
      go("transfer");
    } catch (e) {
      fail(e);
    }
  };
  const flip = (p: string) => setPicked((s) => {
    const n = new Set(s);
    if (!n.delete(p)) n.add(p);
    return n;
  });
  const crumbs = path.split("/").filter(Boolean);
  const head = (key: Key, label: string) => (
    <th aria-sort={sort.key === key ? (sort.down ? "descending" : "ascending") : "none"} className={key}>
      <button type="button" onClick={() => setSort({ key, down: sort.key === key ? !sort.down : key !== "name" })}>
        {label}
        {sort.key === key && (sort.down ? <ArrowDown size={13} /> : <ArrowUp size={13} />)}
      </button>
    </th>
  );

  return (
    <>
      <header className="page-head">
        <div>
          <h1>Files</h1>
          <p>The shared folder on {target.name}</p>
        </div>
        {targets.length > 1 && (
          <select aria-label="Computer" value={target.id} onChange={(e) => setTarget(e.target.value)}>
            {targets.map((t) => <option key={t.id} value={t.id}>{t.name}{t.online ? "" : " (offline)"}</option>)}
          </select>
        )}
      </header>
      {!online ? (
        <Empty title={`${target.name} is offline`}>Connect the cable and open WireLink on it to see its files.</Empty>
      ) : (
        <>
          <div className="toolbar">
            <nav aria-label="Folder" className="crumbs">
              {["", ...crumbs].map((c, i) => {
                const to = crumbs.slice(0, i).join("/");
                const last = i === crumbs.length;
                return (
                  <span key={to}>
                    {i > 0 && <ChevronRight size={14} aria-hidden />}
                    <button type="button" aria-current={last ? "page" : undefined} disabled={last} onClick={() => load(to)}>
                      {i === 0 ? "Shared folder" : c}
                    </button>
                  </span>
                );
              })}
            </nav>
            <input type="search" placeholder="Filter this folder" aria-label="Filter this folder" value={query} onChange={(e) => setQuery(e.target.value)} />
            <Button icon={<FolderPlus size={16} />} aria-label="New folder" title="New folder" onClick={() => setNaming(true)} />
            <Button icon={<RefreshCw size={16} />} aria-label="Refresh" title="Refresh" onClick={() => load(path)} />
          </div>
          {error ? (
            <Empty title="This folder could not be opened" action={<Button onClick={() => load(path)}>Try again</Button>}>{error}</Empty>
          ) : entries === null ? (
            <Loader compact label="Opening folder" />
          ) : entries.length === 0 ? (
            <Empty title="This folder is empty">
              {path === "" && `To share files, put them in the shared folder on ${target.name}. Its location is in Settings there.`}
            </Empty>
          ) : shown.length === 0 ? (
            <Empty title={`Nothing here matches “${query}”`} />
          ) : (
            <table className="files">
              <thead>
                <tr>
                  <th className="tick">
                    <input
                      type="checkbox"
                      aria-label="Select all"
                      checked={chosen.length === shown.length}
                      ref={(el) => { if (el) el.indeterminate = chosen.length > 0 && chosen.length < shown.length; }}
                      onChange={(e) => setPicked(new Set(e.target.checked ? shown.map((x) => x.relative_path) : []))}
                    />
                  </th>
                  {head("name", "Name")}
                  {head("modified_epoch", "Changed")}
                  {head("size", "Size")}
                  <th className="act"><span className="sr-only">Download</span></th>
                </tr>
              </thead>
              <tbody>
                {shown.slice(0, limit).map((e) => (
                  <tr key={e.relative_path} className={picked.has(e.relative_path) ? "picked" : ""}>
                    <td className="tick">
                      <input type="checkbox" aria-label={`Select ${e.name}`} checked={picked.has(e.relative_path)} onChange={() => flip(e.relative_path)} />
                    </td>
                    <td className="name">
                      {e.is_dir ? (
                        <button type="button" title={e.name} onClick={() => load(e.relative_path)}><Folder size={18} aria-hidden />{e.name}</button>
                      ) : (
                        <span title={e.name}><File size={18} aria-hidden />{e.name}</span>
                      )}
                    </td>
                    <td className="modified_epoch">{when(e.modified_epoch)}</td>
                    <td className="size nums">{e.is_dir ? "" : bytes(e.size)}</td>
                    <td className="act">
                      <Button kind="quiet" icon={<Download size={16} />} aria-label={`Download ${e.name}`} title="Download" onClick={() => download([e])} />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {shown.length > limit && (
            <Button onClick={() => setLimit(limit + STEP)}>Show more ({count(shown.length - limit)} left)</Button>
          )}
          {chosen.length > 0 && (
            <div className="selection" role="status">
              <span>
                {chosen.length} selected{size > 0 && `, ${bytes(size)}`}{chosen.some((e) => e.is_dir) && (size > 0 ? " plus folders" : "")}
              </span>
              <Button onClick={() => setPicked(new Set())}>Clear</Button>
              <Button kind="primary" icon={<Download size={16} />} onClick={() => download(chosen)}>
                Download {chosen.every((e) => !e.is_dir) ? nFiles(chosen.length) : `${chosen.length} items`}
              </Button>
            </div>
          )}
        </>
      )}
      {naming && <NewFolder deviceId={target.id} parent={path} onClose={() => setNaming(false)} onDone={() => { setNaming(false); load(path); }} />}
    </>
  );
}

function NewFolder({ deviceId, parent, onClose, onDone }: { deviceId: string; parent: string; onClose: () => void; onDone: () => void }) {
  const [name, setName] = useState("");
  const [error, setError] = useState("");
  const bad = /[\\/:*?"<>|]/.test(name) || /^\.+$/.test(name.trim());
  const create = () =>
    api.makeFolder(deviceId, [parent, name.trim()].filter(Boolean).join("/")).then(onDone, (e) => setError(String(e)));
  return (
    <Dialog
      title="New folder"
      onClose={onClose}
      actions={
        <>
          <Button onClick={onClose}>Close</Button>
          <Button kind="primary" disabled={!name.trim() || bad} onClick={create}>Create folder</Button>
        </>
      }
    >
      <input type="text" data-autofocus aria-label="Folder name" value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter" && name.trim() && !bad) void create(); }} />
      {(bad || error) && <p className="error" role="alert">{bad ? 'A name cannot contain \\ / : * ? " < > |' : error}</p>}
    </Dialog>
  );
}
