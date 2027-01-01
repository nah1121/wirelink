import { useEffect } from "react";
import { Button, Dialog } from "../components/ui";
import { DeviceIcon } from "../components/Select";
import { count } from "../format";
import { isPhone } from "../phone";
import { useApp } from "../state";

/** Asks where files go that were chosen in the right-click menu, the tray or the Dock. */
export function OutboxDialog() {
  const { outbox, clearOutbox, targets, send, go, settings } = useApp();
  // On Android any app can hand over files, so there is always a question first.
  const only = targets.length === 1 && !isPhone ? targets[0].id : null;
  const names = outbox.map((p) => p.split(/[\\/]/).filter(Boolean).pop() ?? p);
  useEffect(() => {
    if (outbox.length === 0 || !only) return;
    clearOutbox();
    void send(outbox, only);
  }, [outbox, only, send]);
  if (outbox.length === 0 || only) return null;

  const what = outbox.length === 1 ? names[0] : `${count(outbox.length)} items`;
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
      {isPhone && outbox.length > 1 && <p>{names.slice(0, 5).join(", ")}{names.length > 5 && ` and ${count(names.length - 5)} more`}</p>}
      <p>{targets.length === 1 ? "Send it to this computer?" : "Which computer should it go to?"}</p>
      <div className="choices">
        {targets.map((t, i) => (
          <Button key={t.id} data-autofocus={i === 0 || undefined} icon={<DeviceIcon os={t.os} size={18} />} onClick={() => { clearOutbox(); void send(outbox, t.id); }}>
            {t.name}{t.online ? "" : " (offline, goes when connected)"}
          </Button>
        ))}
      </div>
    </Dialog>
  );
}
