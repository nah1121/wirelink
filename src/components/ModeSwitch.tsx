import { Cable, Wifi } from "lucide-react";
import { useState } from "react";
import { api } from "../api";
import { useApp } from "../state";
import type { LinkMode } from "../types";

const MODES: { id: LinkMode; name: string; hint: string; icon: typeof Wifi }[] = [
  { id: "wired", name: "Wired", hint: "Only over a cable between two computers", icon: Cable },
  { id: "wireless", name: "Wireless", hint: "Over your Wi-Fi or home network, and over a cable when there is one", icon: Wifi },
];

export function ModeSwitch() {
  const { settings, setSettings, fail } = useApp();
  const [busy, setBusy] = useState(false);
  const pick = (mode: LinkMode) => {
    if (busy || mode === settings.mode) return;
    setBusy(true);
    api.updateSettings({ mode }).then(setSettings, fail).finally(() => setBusy(false));
  };
  return (
    <div className="mode">
      <div className="mode-switch" role="group" aria-label="Connection">
        {MODES.map(({ id, name, icon: Icon }) => (
          <button key={id} type="button" aria-pressed={settings.mode === id} onClick={() => pick(id)}>
            <Icon size={17} aria-hidden /><span>{name}</span>
          </button>
        ))}
      </div>
      <small>{MODES.find((m) => m.id === settings.mode)!.hint}</small>
    </div>
  );
}
