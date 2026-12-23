import { useState } from "react";
import { api } from "../api";
import { useApp } from "../state";
import type { Diagnostics, Peer } from "../types";
import { Button } from "./ui";

/** This computer uses a fixed address while the other one is on automatic: they cannot meet. */
function adapterToFix(p: Peer, d: Diagnostics | null): string | null {
  if (d?.os !== "windows" || !/^169\.254\./.test(p.ip)) return null;
  const a = d.active_interfaces.find((i) => i.name === p.interface_name);
  const manual = a && a.eligible_for_binding && !a.has_default_gateway && !a.is_link_local && a.ip && !a.ip.includes(":");
  return manual ? a.name : null;
}

/** Explains why a computer that is visible on the cable cannot be used. */
export function PeerProblem({ peer }: { peer: Peer }) {
  const { diag, say, fail } = useApp();
  const [busy, setBusy] = useState(false);
  const n = peer.device_name;
  let title: string;
  let steps: string[];
  if (peer.reachability === "refused") {
    title = `${n} is there, but WireLink is not answering on it`;
    steps = [`Close WireLink on ${n} and open it again.`];
  } else if (peer.reachability === "timed_out" || peer.reachability === "unreachable") {
    title = `${n} is on the cable, but something blocks the connection`;
    steps = [
      peer.os === "windows"
        ? `On ${n}, run the WireLink setup program again. It opens the Windows firewall for WireLink.`
        : `On ${n}, allow WireLink in the firewall (TCP ${peer.port} and UDP 54322).`,
      "Unplug the cable, plug it back in and wait 30 seconds.",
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
          <Button
            disabled={busy}
            onClick={() => {
              setBusy(true);
              api.fixAdapter(adapter).then(say, fail).finally(() => setBusy(false));
            }}
          >
            {busy ? "Waiting for Windows…" : "Set it to automatic"}
          </Button>
        </div>
      )}
    </div>
  );
}
