import { Laptop, Smartphone } from "lucide-react";
import { useState } from "react";
import { api } from "../api";
import { FixedAddress, PeerProblem } from "../components/PeerProblem";
import { Button, Dialog, Empty, Toggle } from "../components/ui";
import { cableName, linkSpeed, osName, when } from "../format";
import { Here, here, isPhone } from "../phone";
import { useApp } from "../state";
import type { Device, Peer } from "../types";

export function ComputersPage() {
  const { peers, devices, diag, targets, settings } = useApp();
  const wireless = settings.mode === "wireless";
  const strangers = peers.filter((p) => !p.trusted);
  return (
    <>
      <header className="page-head"><h1>Computers</h1></header>
      <section>
        <h2>{wireless ? "Nearby, not paired" : "On the cable, not paired"}</h2>
        <FixedAddress />
        {strangers.length === 0 ? (
          <Empty title={peers.length > 0 ? "No other computers found" : wireless ? "No computer found" : "No computer found on the cable"}>
            {peers.length > 0 ? "Every computer that is connected is already paired."
              : wireless ? "Open WireLink on the other computer, set it to Wireless, and connect it to the same Wi-Fi or router. It shows up here within a few seconds."
              : "Install WireLink on the other computer, open it, and connect the two with a cable. It shows up here within a few seconds."}
          </Empty>
        ) : (
          <ul className="cards">{strangers.map((p) => <Stranger key={p.device_id} p={p} />)}</ul>
        )}
        {wireless && <FindByAddress />}
      </section>
      {devices.length > 0 && (
        <section>
          <h2>Paired</h2>
          <ul className="cards">
            {devices.map((d) => <Paired key={d.device_id} d={d} online={targets.find((t) => t.id === d.device_id)?.peer ?? null} />)}
          </ul>
        </section>
      )}
      <section>
        <h2>{wireless ? `Connections of ${here}` : `Cables on ${here}`}</h2>
        {diag && diag.active_interfaces.length > 0 ? (
          <div className="group">
            {diag.active_interfaces.map((a) => (
              <div className="row" key={a.name}>
                <div className="row-text">
                  <span>{a.description || a.name}</span>
                  <small>
                    {[a.name !== a.description && a.name, cableName[a.kind], linkSpeed(a.speed_hint_mbps), a.ip].filter(Boolean).join(" · ")}
                  </small>
                </div>
                <span className={`tone ${a.eligible_for_binding ? "good" : ""}`}>
                  {a.eligible_for_binding ? "Used by WireLink" : a.kind === "phone_usb" ? "Getting ready" : a.has_default_gateway ? "Goes to a router" : "Getting ready"}
                </span>
              </div>
            ))}
          </div>
        ) : (
          <Empty title={wireless ? "Not connected" : "No cable connected"}>
            {wireless ? "Connect to a Wi-Fi network or a router." 
              : isPhone ? "Connect this device to the computer with a USB cable and turn on USB tethering in Android's settings."
              : "Use a network cable, a USB network adapter, or a USB4 or Thunderbolt cable. Charging cables carry no data between computers."}
          </Empty>
        )}
      </section>
    </>
  );
}

/** Some networks keep computers from noticing each other but still let them connect. */
function FindByAddress() {
  const { diag, say, fail } = useApp();
  const [address, setAddress] = useState("");
  const [busy, setBusy] = useState(false);
  const mine = diag?.active_interfaces.filter((a) => a.eligible_for_binding && /^\d+\./.test(a.ip)).map((a) => a.ip) ?? [];
  return (
    <div className="group">
      <form
        className="row"
        onSubmit={(e) => {
          e.preventDefault();
          setBusy(true);
          api.findAddress(address).then((n) => { say(`Found ${n}.`); setAddress(""); }, fail).finally(() => setBusy(false));
        }}
      >
        <label className="row-text" htmlFor="address">
          <span>Not in the list? Enter its address</span>
          <small>{mine.length > 0 ? `The address of ${here} is ${mine.join(" or ")}` : `${Here} has no address yet`}</small>
        </label>
        <div className="row-actions">
          <input id="address" type="text" inputMode="decimal" placeholder="192.168.1.20" value={address} onChange={(e) => setAddress(e.target.value)} />
          <button type="submit" className="btn" disabled={busy || !address.trim()}>{busy ? "Looking…" : "Find"}</button>
        </div>
      </form>
    </div>
  );
}

function Stranger({ p }: { p: Peer }) {
  const { pair } = useApp();
  return (
    <li className="card">
      <div className="card-main">
        <span className="way">{p.os === "android" ? <Smartphone size={18} aria-hidden /> : <Laptop size={18} aria-hidden />}</span>
        <div className="card-text">
          <div className="card-title"><strong>{p.device_name}</strong><small>{[osName(p.os), cableName[p.cable_kind]].filter(Boolean).join(", ")}</small></div>
          <div className="card-line">
            <span>{p.proto < 1 ? "Runs an older WireLink. Update it there first, then pair." : p.identity_changed ? "Was paired before, but its identity changed." : "Ready to pair"}</span>
          </div>
        </div>
        <Button kind="primary" disabled={p.proto < 1} onClick={() => pair(p.device_id)}>{p.identity_changed ? "Pair again" : "Pair"}</Button>
      </div>
      {p.identity_changed && (
        <div className="notice warn">
          This is normal if WireLink or the system was reinstalled on {p.device_name}. If nothing was reinstalled, do not
          pair: another computer may be using its name.
        </div>
      )}
      <PeerProblem peer={p} />
    </li>
  );
}

function Paired({ d, online }: { d: Device; online: Peer | null }) {
  const { setDevices, fail, say, settings } = useApp();
  const [asking, setAsking] = useState(false);
  const name = d.name || "Paired computer";
  const set = (patch: Partial<Device>) => api.updateDevice(d.device_id, patch).then(setDevices, fail);
  return (
    <li className="card">
      <div className="card-main">
        <span className={`way ${online ? "receive" : ""}`}>{d.os === "android" ? <Smartphone size={18} aria-hidden /> : <Laptop size={18} aria-hidden />}</span>
        <div className="card-text">
          <div className="card-title"><strong>{name}</strong><small>{osName(d.os)}</small></div>
          <div className="card-line">
            <span className={`tone ${online ? "good" : ""}`}>{online ? "Connected" : d.last_seen_epoch ? `Last connected ${when(d.last_seen_epoch).toLowerCase()}` : "Offline"}</span>
          </div>
        </div>
        <Button onClick={() => setAsking(true)}>Remove</Button>
      </div>
      {online && <PeerProblem peer={online} />}
      <div className="group flat">
        <Toggle
          label="Accept its files without asking"
          hint={settings.auto_accept ? "Already on for every computer in Settings." : undefined}
          on={d.auto_accept || settings.auto_accept}
          disabled={settings.auto_accept}
          onChange={(v) => set({ auto_accept: v })}
        />
        <Toggle label="Let it open my shared folder" hint="It can see, download and add folders there." on={d.allow_browse} onChange={(v) => set({ allow_browse: v })} />
        <Toggle label="Treat its files like internet downloads" hint="The system warns before opening programs that came from it." on={d.mark_downloads} onChange={(v) => set({ mark_downloads: v })} />
      </div>
      {asking && (
        <Dialog
          title={`Remove ${name}?`}
          onClose={() => setAsking(false)}
          actions={
            <>
              <Button data-autofocus onClick={() => setAsking(false)}>Keep</Button>
              <Button kind="danger" onClick={() => { setAsking(false); api.removeDevice(d.device_id).then(() => say(`${name} was removed.`), fail); }}>Remove</Button>
            </>
          }
        >
          <p>Transfers with it stop, and it can no longer send files here or open your shared folder. Files you already received stay. To use it again, pair it again.</p>
        </Dialog>
      )}
    </li>
  );
}
