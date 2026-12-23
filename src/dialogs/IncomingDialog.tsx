import { FileText, Folder } from "lucide-react";
import { useState } from "react";
import { api } from "../api";
import { Button, Dialog } from "../components/ui";
import { bytes, files } from "../format";
import { useApp } from "../state";
import type { IncomingRequest } from "../types";

export function IncomingDialog() {
  const r = useApp().requests[0];
  // A new question starts from scratch, above all with "Always accept" switched off.
  return r ? <Question key={r.request_id} r={r} /> : null;
}

/** Asks before anything is saved. Decline has the focus, so a stray key press accepts nothing. */
function Question({ r }: { r: IncomingRequest }) {
  const { requests, dropRequest, settings, fail, setDevices } = useApp();
  const [always, setAlways] = useState(false);
  const answer = async (ok: boolean) => {
    dropRequest(r.request_id);
    try {
      const open = await api.respondIncoming(r.request_id, ok);
      if (!open && ok) fail(`${r.peer_name} is no longer waiting for an answer.`);
      if (ok && always) setDevices(await api.updateDevice(r.peer_id, { auto_accept: true }));
    } catch (e) {
      fail(e);
    }
  };
  const text = r.kind === "text";
  return (
    <Dialog
      title={text ? `${r.peer_name} wants to send you a text` : `${r.peer_name} wants to send you ${r.file_count > 1 ? files(r.file_count) : "a file"}`}
      actions={
        <>
          <Button data-autofocus onClick={() => answer(false)}>Decline</Button>
          <Button kind="primary" onClick={() => answer(true)}>Accept</Button>
        </>
      }
    >
      <div className="offer">
        {r.file_count > 1 ? <Folder size={28} aria-hidden /> : <FileText size={28} aria-hidden />}
        <div>
          <strong>{r.label}</strong>
          <small>{text ? bytes(r.total_bytes) : `${r.file_count > 1 ? `${files(r.file_count)}, ` : ""}${bytes(r.total_bytes)}`}</small>
        </div>
      </div>
      {!text && <p>Saves to {settings.download_dir}</p>}
      <label className="check">
        <input type="checkbox" checked={always} onChange={(e) => setAlways(e.target.checked)} />
        Always accept from {r.peer_name}
      </label>
      {requests.length > 1 && <p>{requests.length - 1} more waiting after this one.</p>}
    </Dialog>
  );
}
