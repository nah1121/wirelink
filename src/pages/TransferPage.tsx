import { Copy, FilePlus2, FolderPlus, HardDriveUpload, MessageSquareText, X } from "lucide-react";
import { useState } from "react";
import { api, pickFiles, pickFolder } from "../api";
import { LinkBar } from "../components/LinkBar";
import { TransferCard } from "../components/TransferCard";
import { Button, Empty } from "../components/ui";
import { MoveDialog } from "../dialogs/MoveDialog";
import { TextDialog } from "../dialogs/TextDialog";
import { when } from "../format";
import { isPhone } from "../phone";
import { useApp } from "../state";

export function TransferPage() {
  const { target, targets, transfers, texts, dropText, send, fail, say, go } = useApp();
  const [dialog, setDialog] = useState<"text" | "move" | null>(null);
  const can = !!target?.online;
  const finished = transfers.some((t) => ["completed", "failed", "cancelled", "declined", "partial"].includes(t.state));

  return (
    <>
      <h1 className="sr-only">Transfer</h1>
      <LinkBar />
      <section className={`dropzone ${target ? "" : "off"}`}>
        <h2>{target ? `Send to ${target.name}` : "Send files"}</h2>
        <p>
          {can && isPhone ? "Choose files here, or press Share in any other app and pick WireLink."
            : can ? "Drop files or folders anywhere in this window, or choose them here."
            : target ? `${target.name} is not connected. Choose files now and they go by themselves once it is.`
            : targets.length === 0 ? "Pair the other computer once, then send as often as you like." : "Choose a computer above."}
        </p>
        <div className="drop-actions">
          {targets.length === 0 ? (
            <Button kind="primary" onClick={() => go("computers")}>Pair a computer</Button>
          ) : (
            <>
              <Button kind="primary" icon={<FilePlus2 size={18} />} disabled={!target} onClick={() => pickFiles().then((p) => send(p), fail)}>Choose files</Button>
              <Button icon={<FolderPlus size={18} />} disabled={!target} onClick={() => pickFolder("Choose a folder to send").then((p) => (p ? send([p]) : undefined), fail)}>Choose a folder</Button>
              <Button icon={<MessageSquareText size={18} />} disabled={!can} onClick={() => setDialog("text")}>Send text</Button>
              {!isPhone && <Button icon={<HardDriveUpload size={18} />} disabled={!can} onClick={() => setDialog("move")}>Move to a new PC</Button>}
            </>
          )}
        </div>
      </section>

      {texts.map((t) => (
        <section key={t.id} className="text-card">
          <header>
            <span>Text from <strong>{t.peer_name}</strong>, {when(t.received_epoch).toLowerCase()}</span>
            <Button icon={<Copy size={16} />} onClick={() => navigator.clipboard.writeText(t.text).then(() => say("Text copied."), fail)}>Copy</Button>
            <Button kind="quiet" icon={<X size={18} />} aria-label="Dismiss text" onClick={() => { dropText(t.id); void api.dismissText(t.id); }} />
          </header>
          <pre>{t.text}</pre>
        </section>
      ))}

      <section>
        <div className="section-head">
          <h2>Transfers</h2>
          {finished && <Button kind="quiet" onClick={() => api.clearFinished().catch(fail)}>Clear finished</Button>}
        </div>
        {transfers.length === 0
          ? <Empty title="Nothing here yet">Files you send or receive show up here with their progress.</Empty>
          : <ul className="cards">{transfers.map((b) => <TransferCard key={b.id} b={b} />)}</ul>}
      </section>
      {dialog === "text" && target && <TextDialog target={target} onClose={() => setDialog(null)} />}
      {dialog === "move" && target && <MoveDialog target={target} onClose={() => setDialog(null)} />}
    </>
  );
}
