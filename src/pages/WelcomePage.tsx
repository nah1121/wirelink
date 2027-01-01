import { Check } from "lucide-react";
import type { ReactNode } from "react";
import { api } from "../api";
import { LogoMark } from "../components/Logo";
import { ModeSwitch } from "../components/ModeSwitch";
import { FixedAddress, PeerProblem } from "../components/PeerProblem";
import { Button } from "../components/ui";
import { isPhone } from "../phone";
import { useApp } from "../state";

/** First run. The steps tick themselves off as they happen. */
export function WelcomePage() {
  const { diag, peers, targets, setSettings, fail, pair, version, settings } = useApp();
  const paired = targets.filter((t) => t.online);
  const strangers = peers.filter((p) => !p.trusted);
  const wireless = settings.mode === "wireless";
  const broken = diag?.status === "listener_failed";
  const cable = !broken && (diag?.status === "ready" || peers.length > 0);
  const seen = peers.length > 0;
  const finish = () => api.updateSettings({ onboarded: true }).then(setSettings, fail);

  return (
    <main className="welcome">
      <LogoMark size={72} />
      <h1>{isPhone ? "Connect to your computer" : "Connect your two computers"}</h1>
      <p>WireLink copies files straight from one to the other. No internet, no account.</p>
      <ModeSwitch />
      <ol>
        <Step n={1} done={cable} title={wireless ? "Connect both to the same network" : isPhone ? "Connect a USB cable to the computer" : "Plug a cable into both computers"}>
          <p>{wireless ? "The same Wi-Fi or router. Without one, turn on the mobile hotspot on one and connect the other to it."
            : isPhone ? "Then open Android's settings and turn on USB tethering. It is greyed out until the cable is in. If the computer is a Mac, choose Wireless on both."
            : "A network cable works, with a USB network adapter if there is no port. So does a USB4 or Thunderbolt cable. USB charging cables do not."}</p>
          {!cable && diag && <p className="tone warn" role="status">{diag.headline}</p>}
          {!cable && diag && !["no_cable_detected", "no_network"].includes(diag.status) && <ul>{diag.recommendations.map((r) => <li key={r}>{r}</li>)}</ul>}
        </Step>
        <Step n={2} done={seen} title="Open WireLink on the other computer">
          <p>Install version {version} there too{wireless && " and set it to Wireless"}. The two find each other by themselves.</p>
          {cable && !seen && <p role="status">Looking for the other computer. This can take up to 30 seconds.</p>}
          {cable && !seen && <FixedAddress />}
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
