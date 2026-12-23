import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { Button, Dialog } from "../components/ui";
import { useApp, type TargetPc } from "../state";

export function TextDialog({ target, onClose }: { target: TargetPc; onClose: () => void }) {
  const { say, fail } = useApp();
  const closed = useRef(false);
  useEffect(() => {
    closed.current = false;
    return () => { closed.current = true; };
  }, []);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const send = async () => {
    setBusy(true);
    setError("");
    try {
      await api.sendText(target.id, text);
      say(`Text sent to ${target.name}.`);
      if (!closed.current) onClose();
    } catch (e) {
      if (closed.current) return fail(`Your text did not reach ${target.name}: ${String(e)}`);
      // Stay open, so the text is not lost.
      setError(String(e));
      setBusy(false);
    }
  };
  return (
    <Dialog
      title={`Send text to ${target.name}`}
      onClose={onClose}
      actions={
        <>
          <Button onClick={onClose}>Close</Button>
          <Button kind="primary" disabled={busy || !text.trim()} onClick={send}>{busy ? `Waiting for ${target.name}…` : "Send text"}</Button>
        </>
      }
    >
      <textarea data-autofocus rows={8} value={text} aria-label="Text to send" placeholder="Paste a link or write a note" disabled={busy} onChange={(e) => setText(e.target.value)} />
      {error && <p className="error" role="alert">{error}</p>}
    </Dialog>
  );
}
