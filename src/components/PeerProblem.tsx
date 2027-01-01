import { useState } from "react";
import { api } from "../api";
import { useApp } from "../state";
import type { Diagnostics, Peer } from "../types";
import { Button } from "./ui";

/** This computer uses a fixed address while the other one is on automatic: they cannot meet. */
function adapterToFix(p: Peer, d: Diagnostics | null): string | null {
  if (p.cable_kind === "wifi" || p.cable_kind === "home_network" || d?.os !== "windows" || !/^169\.254\./.test(p.ip)) return null;
  const a = d.active_interfaces.find((i) => i.name === p.interface_name);
  const manual = a && a.eligible_for_binding && !a.has_default_gateway && !a.is_link_local && a.ip && !a.ip.includes(":");
  return manual ? a.name : null;
}

/** Explains why a computer that is visible cannot be used. */
export function PeerProblem({ peer }: { peer: Peer }) {
  const { diag } = useApp();
  const n = peer.device_name;
  let title: string;
  let steps: string[];
  if (peer.reachability === "refused") {
    title = `${n} is there, but WireLink is not answering on it`;
    steps = [`Close WireLink on ${n} and open it again.`];
  } else if (peer.reachability === "timed_out" || peer.reachability === "unreachable") {
    title = `${n} is there, but something blocks the connection`;
    steps = [
      peer.os === "android" ? `On ${n}, open WireLink and keep it on the screen.`
        : peer.os === "windows"
        ? `On ${n}, run the WireLink setup program again. It opens the Windows firewall for WireLink.`
        : `On ${n}, allow WireLink in the firewall (TCP ${peer.port} and UDP 54322).`,
      peer.cable_kind === "wifi" || peer.cable_kind === "home_network"
        ? "Turn off any VPN on both. On a guest network, switch to the normal one."
        : "Unplug the cable, plug it back in and wait 30 seconds.",
    ];
  } else {
    return null;
  }
  const adapter = adapterToFix(peer, diag);
  return (
    <div className="notice warn column" role="status">
      <strong>{title}</strong>
      <ul>{steps.map((s) => <li key={s}>{s}</li>)}</ul>
      {adapter && (
        <div>
          <p>The network adapter “{adapter}” on this computer has a fixed address, which often causes this.</p>
          <SetAutomatic adapter={adapter} />
        </div>
      )}
    </div>
  );
}

function SetAutomatic({ adapter }: { adapter: string }) {
  const { say, fail } = useApp();
  const [busy, setBusy] = useState(false);
  return (
    <Button
      disabled={busy}
      onClick={() => {
        setBusy(true);
        api.fixAdapter(adapter).then(say, fail).finally(() => setBusy(false));
      }}
    >
      {busy ? "Waiting for Windows…" : "Set it to automatic"}
    </Button>
  );
}

/** With a fixed address on this end, the other computer may never show up at all. */
export function FixedAddress() {
  const { diag, peers, settings } = useApp();
  if (settings.mode === "wireless") return null;
  const a = diag?.active_interfaces.find((i) => i.fixed_address && i.eligible_for_binding && !peers.some((p) => p.interface_name === i.name));
  if (!a) return null;
  return (
    <div className="notice warn column" role="status">
      <strong>The other computer does not show up?</strong>
      <p>The cable port “{a.name}” of this computer has a fixed address ({a.ip}). Most computers use automatic addresses, and the two cannot find each other then. If you also plug this port into a router that needs the fixed address, write it down first.</p>
      <div><SetAutomatic adapter={a.name} /></div>
    </div>
  );
}
