import { Check } from "lucide-react";
import type { ReactNode } from "react";
import { api } from "../api";
import { LogoMark } from "../components/Logo";
import { PeerProblem } from "../components/PeerProblem";
import { Button } from "../components/ui";
import { useApp } from "../state";

/** First run. The steps tick themselves off as they happen. */
export function WelcomePage() {
  const { diag, peers, targets, setSettings, fail, pair, version, settings } = useApp();
  const paired = targets.filter((t) => t.online);
  const strangers = peers.filter((p) => !p.trusted);
  const broken = diag?.status === "listener_failed";
  const cable = !broken && (diag?.status === "ready" || peers.length > 0);
  const seen = peers.length > 0;
  const finish = () => api.updateSettings({ onboarded: true }).then(setSettings, fail);

  return (
    <main className="welcome">
      <LogoMark size={72} />
      <h1>Connect your two computers</h1>
      <p>WireLink copies files over one cable. No internet, no account, nothing leaves the cable.</p>
      <ol>
        <Step n={1} done={cable} title="Plug a cable into both computers">
          <p>A network cable works, with a USB network adapter if there is no port. So does a USB4 or Thunderbolt cable. USB charging cables do not.</p>
          {!cable && diag && <p className="tone warn" role="status">{diag.headline}</p>}
          {!cable && diag && diag.status !== "no_cable_detected" && <ul>{diag.recommendations.map((r) => <li key={r}>{r}</li>)}</ul>}
        </Step>
        <Step n={2} done={seen} title="Open WireLink on the other computer">
          <p>Install version {version} there too. The computers find each other by themselves.</p>
          {cable && !seen && <p role="status">Looking for the other computer. This can take up to 30 seconds.</p>}
        </Step>
        <Step n={3} done={paired.length > 0} title="Pair them">
          {paired.length > 0 ? <p>{settings.device_name} and {paired[0].name} are paired.</p>
            : <p>Both screens show the same code. Compare it once, and they trust each other from then on.</p>}
          {strangers.map((p) => (
            <div key={p.device_id}>
              <div className="pairable">
                <strong>{p.device_name}</strong>
                {p.proto < 1 ? <span>Update WireLink there first</span> : <Button kind="primary" onClick={() => pair(p.device_id)}>Pair</Button>}
              </div>
              <PeerProblem peer={p} />
            </div>
          ))}
        </Step>
      </ol>
      <Button kind={paired.length > 0 ? "primary" : "quiet"} onClick={finish}>{paired.length > 0 ? "Start sending files" : "Skip for now"}</Button>
    </main>
  );
}

function Step({ n, done, title, children }: { n: number; done: boolean; title: string; children: ReactNode }) {
  return (
    <li className={done ? "done" : ""}>
      <span className="step-mark">{done ? <Check size={16} aria-label="Done" /> : n}</span>
      <div><h2>{title}</h2>{children}</div>
    </li>
  );
}
