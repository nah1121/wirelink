import { Check } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { LogoMark } from "../components/Logo";
import { Button } from "../components/ui";
import type { PhoneStatus } from "../phone";
import { useApp } from "../state";
import { Select } from "../components/Select";

const SEEN = "wirelink.access";
export const accessDone = () => localStorage.getItem(SEEN) !== null;

/** First start on Android: what WireLink needs from the system, and why. */
export function AccessPage({ status, onDone }: { status: PhoneStatus; onDone: () => void }) {
  const { fail, settings, setSettings } = useApp();
  const [busy, setBusy] = useState(false);
  const [first] = useState(!accessDone());
  const [all, setAll] = useState(true);
  const go = async () => {
    setBusy(true);
    try {
      // The first storage is the built-in one.
      if (first && all) setSettings(await api.updateSettings({ shared_dir: (await api.phoneFolders("")).folders[0].path }));
      localStorage.setItem(SEEN, "1");
      onDone();
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };
  // One tap asks for everything: each next question comes when the one before is answered.
  const [asking, setAsking] = useState(false);
  const [asked, setAsked] = useState(false);
  const turn = useRef({ done: new Set<string>(), at: 0 });
  const ask = (what: string) => {
    turn.current.done.add(what);
    turn.current.at = Date.now();
    api.phoneSettings(what).catch(fail);
  };
  useEffect(() => {
    if (!asking) return;
    const t = window.setInterval(() => {
      // Give the question a moment to appear. After that, being in front again means that it is over,
      // whatever the answer was.
      if (document.hidden || Date.now() - turn.current.at < 1500) return;
      void api.phoneStatus().then((s) => {
        if (!s.front) return;
        const next = ["files", "notifications", "battery"].find((w) => !s[w as "files" | "notifications" | "battery"] && !turn.current.done.has(w));
        if (next) return ask(next);
        setAsking(false);
        setAsked(true);
      }, () => {});
    }, 400);
    return () => window.clearInterval(t);
  }, [asking]);
  const steps = [
    { what: "files", done: status.files, title: "Access to your files", text: "To send any file and save what arrives. In the list that opens, turn WireLink on, then come back.", need: true },
    { what: "notifications", done: status.notifications, title: "Notifications", text: "So you see when someone wants to send you something while WireLink is not open." },
    { what: "battery", done: status.battery, title: "Keep running in the background", text: "Without this, Android may cut off WireLink while the screen is off. It uses some more battery." },
  ];
  return (
    <main className="welcome">
      <LogoMark size={72} />
      <h1>Set up this device</h1>
      <p>WireLink needs these once, so that nothing gets in the way later. It only talks to computers on your own network or cable.</p>
      <ol>
        {steps.map((s, i) => (
          <li key={s.what} className={s.done ? "done" : ""}>
            <span className="step-mark">{s.done ? <Check size={16} aria-label="Done" /> : i + 1}</span>
            <div>
              <h2>{s.title}{!s.need && <small> (recommended)</small>}</h2>
              <p>{s.text}</p>
              {!s.done && asked && !asking && <div><Button onClick={() => ask(s.what)}>Allow</Button></div>}
            </div>
          </li>
        ))}
        {first && (
          <li className={status.files ? "done" : ""}>
            <span className="step-mark">{steps.length + 1}</span>
            <div>
              <h2>What your paired computers can open</h2>
              <p>They can look at these files and download them. You can change this in Settings.</p>
              <div>
                <Select
                  label="What your paired computers can open"
                  value={all ? "all" : "one"}
                  onChange={(v) => setAll(v === "all")}
                  choices={[
                    { value: "all", label: "All folders on this device", hint: "Photos and downloads too" },
                    { value: "one", label: `Only the folder ${settings.shared_dir.split("/").pop()}`, hint: "You put in there what they may see" },
                  ]}
                />
              </div>
            </div>
          </li>
        )}
      </ol>
      {!asked && steps.some((s) => !s.done) && (
        <Button kind="primary" disabled={asking} onClick={() => { turn.current = { done: new Set(), at: 0 }; setAsking(true); }}>{asking ? "Waiting for your answers" : "Allow all"}</Button>
      )}
      <Button kind={status.files && (asked || steps.every((s) => s.done)) ? "primary" : "quiet"} disabled={!status.files || busy} onClick={go}>Continue</Button>
    </main>
  );
}
