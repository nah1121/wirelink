import { Laptop } from "lucide-react";
import { useEffect } from "react";
import { Button, Dialog } from "../components/ui";
import { count } from "../format";
import { useApp } from "../state";

/** Asks where files go that were chosen in the right-click menu, the tray or the Dock. */
export function OutboxDialog() {
  const { outbox, clearOutbox, targets, send, go, settings } = useApp();
  const only = targets.length === 1 ? targets[0].id : null;
  useEffect(() => {
    if (outbox.length === 0 || !only) return;
    clearOutbox();
    void send(outbox, only);
  }, [outbox, only, send]);
  if (outbox.length === 0 || only) return null;

  const what = outbox.length === 1 ? outbox[0].split(/[\\/]/).filter(Boolean).pop() : `${count(outbox.length)} items`;
  if (targets.length === 0) {
    return (
      <Dialog
        title="Pair a computer first"
        onClose={clearOutbox}
        actions={settings.onboarded && <Button data-autofocus kind="primary" onClick={() => { clearOutbox(); go("computers"); }}>Pair a computer</Button>}
      >
        <p>There is no computer to send {what} to yet. Pair one, then choose it again.</p>
      </Dialog>
    );
  }
  return (
    <Dialog title={`Send ${what}`} onClose={clearOutbox}>
      <p>Which computer should it go to?</p>
      <div className="choices">
        {targets.map((t, i) => (
          <Button key={t.id} data-autofocus={i === 0 || undefined} icon={<Laptop size={18} />} onClick={() => { clearOutbox(); void send(outbox, t.id); }}>
            {t.name}{t.online ? "" : " (offline, goes when connected)"}
          </Button>
        ))}
      </div>
    </Dialog>
  );
}
