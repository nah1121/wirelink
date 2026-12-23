import { useEffect, useState } from "react";
import { api, pickFolder } from "../api";
import { Button, Dialog } from "../components/ui";
import { bytes, files } from "../format";
import { useApp, type TargetPc } from "../state";
import type { Amount } from "../types";

interface Item {
  name: string;
  path: string;
  on: boolean;
  size: Amount | null | "error";
}

/** Copy the usual personal folders into one clearly named folder on the other computer. */
export function MoveDialog({ target, onClose }: { target: TargetPc; onClose: () => void }) {
  const { settings, go, fail } = useApp();
  const [items, setItems] = useState<Item[]>([]);
  const [busy, setBusy] = useState(false);
  const dest = `From ${settings.device_name}`;

  const measure = (path: string) => {
    const put = (size: Item["size"]) => setItems((l) => l.map((i) => (i.path === path ? { ...i, size } : i)));
    api.measure(path).then(put, () => put("error"));
  };
  useEffect(() => {
    api.personalFolders().then((l) => {
      setItems(l.map((f) => ({ ...f, on: true, size: null })));
      l.forEach((f) => measure(f.path));
    }, fail);
  }, []);

  const picked = items.filter((i) => i.on);
  const known = picked.map((i) => i.size).filter((s): s is Amount => !!s && s !== "error");
  const total = known.reduce((a, s) => ({ files: a.files + s.files, bytes: a.bytes + s.bytes }), { files: 0, bytes: 0 });

  const add = async () => {
    const p = await pickFolder("Choose another folder");
    if (!p || items.some((i) => i.path === p)) return;
    setItems((l) => [...l, { name: p.split(/[\\/]/).filter(Boolean).pop() ?? p, path: p, on: true, size: null }]);
    measure(p);
  };
  const start = async () => {
    setBusy(true);
    try {
      await api.sendPaths(target.id, picked.map((i) => i.path), dest, `${dest} (${picked.length === 1 ? picked[0].name : `${picked.length} folders`})`);
      go("transfer");
      onClose();
    } catch (e) {
      fail(e);
      setBusy(false);
    }
  };

  return (
    <Dialog
      title={`Move to ${target.name}`}
      onClose={onClose}
      wide
      actions={
        <>
          <span className="grow nums">{files(total.files)}, {bytes(total.bytes)}{known.length < picked.length ? " so far" : ""}</span>
          <Button onClick={onClose}>Close</Button>
          <Button kind="primary" disabled={busy || picked.length === 0} onClick={start}>Copy {picked.length === 1 ? "1 folder" : `${picked.length} folders`}</Button>
        </>
      }
    >
      <p>
        Copies your personal folders into “{dest}” on {target.name}. Nothing is deleted here. Programs, their settings and
        passwords are not included.
      </p>
      <ul className="picks">
        {items.map((i) => (
          <li key={i.path}>
            <label>
              <input type="checkbox" checked={i.on} onChange={() => setItems((l) => l.map((x) => (x.path === i.path ? { ...x, on: !x.on } : x)))} />
              <span><strong>{i.name}</strong><small title={i.path}>{i.path}</small></span>
              <span className="nums">{i.size === null ? "Counting…" : i.size === "error" ? "Cannot be read" : bytes(i.size.bytes)}</span>
            </label>
          </li>
        ))}
      </ul>
      <Button onClick={() => add().catch(fail)}>Add another folder</Button>
    </Dialog>
  );
}
