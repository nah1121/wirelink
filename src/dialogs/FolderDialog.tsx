import { ChevronLeft, Folder } from "lucide-react";
import { useEffect, useState } from "react";
import { api } from "../api";
import { Loader } from "../components/Logo";
import { Button, Dialog } from "../components/ui";
import { onFolderQuestion, useBack, type FolderQuestion } from "../phone";

/** Chooses a folder on the phone. */
export function FolderDialog() {
  const [q, setQ] = useState<FolderQuestion | null>(null);
  useEffect(() => {
    onFolderQuestion(setQ);
    return () => onFolderQuestion(null);
  }, []);
  return q && <Chooser title={q.title} onDone={(p) => { setQ(null); q.answer(p); }} />;
}

function Chooser({ title, onDone }: { title: string; onDone: (path: string | null) => void }) {
  const [list, setList] = useState<Awaited<ReturnType<typeof api.phoneFolders>> | null>(null);
  const [error, setError] = useState("");
  const open = (path: string) => api.phoneFolders(path).then((l) => { setList(l); setError(""); }, (e) => setError(String(e)));
  useEffect(() => {
    // With one storage there is nothing to choose at the top.
    api.phoneFolders("").then((l) => (l.folders.length === 1 ? open(l.folders[0].path) : setList(l)), (e) => setError(String(e)));
  }, []);
  const up = list?.parent ?? null;
  useBack(3, () => {
    if (up) void open(up);
    return !!up;
  });
  const name = list?.path.split("/").pop();
  return (
    <Dialog
      title={title}
      onClose={() => onDone(null)}
      actions={
        <>
          <Button onClick={() => onDone(null)}>Cancel</Button>
          <Button kind="primary" disabled={!list?.path} onClick={() => onDone(list!.path)}>{!list?.path ? "Choose" : list.parent === "" ? "Choose the whole storage" : `Choose “${name}”`}</Button>
        </>
      }
    >
      {error && <p className="error" role="alert">{error}</p>}
      {!list ? !error && <Loader compact label="Opening folder" /> : (
        <ul className="picks folders">
          {up !== null && <li><button type="button" onClick={() => open(up)}><ChevronLeft size={18} aria-hidden /><span>Back</span></button></li>}
          {list.folders.map((f) => <li key={f.path}><button type="button" onClick={() => open(f.path)}><Folder size={18} aria-hidden /><span>{f.name}</span></button></li>)}
          {list.folders.length === 0 && <li className="none">No folders in here</li>}
        </ul>
      )}
    </Dialog>
  );
}
