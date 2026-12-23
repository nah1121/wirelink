import { ChevronDown, Laptop } from "lucide-react";
import { cableName, linkLimit } from "../format";
import { useApp } from "../state";
import { ModeSwitch } from "./ModeSwitch";
import { Button } from "./ui";
import { PeerProblem } from "./PeerProblem";

/** The two computers and the connection between them, drawn like the WireLink mark. */
export function LinkBar() {
  const { settings, target, targets, setTarget, diag, transfers, peers, go } = useApp();
  const moving = transfers.filter((t) => t.state === "active" && t.peer_id === target?.id);
  const out = moving.some((t) => t.direction === "send");
  const into = moving.some((t) => t.direction === "receive");
  const adapter = diag?.active_interfaces.find((a) => a.name === target?.peer?.interface_name)
    ?? diag?.active_interfaces.find((a) => a.eligible_for_binding);
  const wireless = settings.mode === "wireless";
  const strangers = peers.filter((p) => !p.trusted);

  const on = !!target?.online;
  const blocked = on && ["refused", "timed_out", "unreachable"].includes(target.peer!.reachability);
  const word = blocked ? "Cannot be reached" : on ? "Connected" : "Offline";
  const label = on
    ? [cableName[target.peer!.cable_kind], linkLimit(target.peer!.cable_kind, adapter?.speed_hint_mbps ?? null)].filter(Boolean).join(", ")
    : diag?.status === "ready"
      ? target ? `${wireless ? "Looking" : "Cable ready, waiting"} for ${target.name}` : diag.headline
      : diag?.headline ?? "Looking for a connection";

  return (
    <section className="linkbar" aria-label="Connection">
      <ModeSwitch />
      <div className={`link ${on && !blocked ? "on" : ""} ${out ? "out" : ""} ${into ? "into" : ""}`}>
        <div className="pc mine">
          <Laptop size={22} aria-hidden />
          <div>
            <strong>{settings.device_name}</strong>
            <small>This computer</small>
          </div>
        </div>
        <div className="wire">
          <span className="wire-line" aria-hidden />
          <span className="wire-label" role="status">{label}</span>
        </div>
        <div className={`pc theirs ${blocked ? "off blocked" : on ? "" : "off"}`}>
          <Laptop size={22} aria-hidden />
          {targets.length > 1 ? (
            <div className="pick">
              <label htmlFor="target">{word}</label>
              <select id="target" value={target?.id ?? ""} onChange={(e) => setTarget(e.target.value)}>
                {targets.map((t) => (
                  <option key={t.id} value={t.id}>{t.name}{t.online || t.id === target?.id ? "" : " (offline)"}</option>
                ))}
              </select>
              <ChevronDown size={16} aria-hidden />
            </div>
          ) : (
            <div>
              <strong>{target?.name ?? "Other computer"}</strong>
              <small>{target ? word : "Not paired yet"}</small>
            </div>
          )}
        </div>
      </div>
      {on && diag?.status === "listener_failed" && (
        <div className="notice warn column" role="alert">
          <strong>{diag.headline}</strong>
          <ul>{diag.recommendations.map((r) => <li key={r}>{r}</li>)}</ul>
        </div>
      )}
      {target?.peer && <PeerProblem peer={target.peer} />}
      {!on && diag && diag.status !== "ready" && (
        <ul className="tips">{diag.recommendations.map((r) => <li key={r}>{r}</li>)}</ul>
      )}
      {!on && diag?.status === "ready" && target && (
        <ul className="tips">
          <li>Check that {target.name} is awake and WireLink is open on it{wireless ? ", also set to Wireless" : ""}.</li>
          {wireless && <li>Both computers must be on the same network. Guest networks often keep them apart.</li>}
          {diag.recommendations.map((r) => <li key={r}>{r}</li>)}
        </ul>
      )}
      {strangers.length > 0 && (
        <div className="notice">
          <span>
            {strangers.length === 1 ? <><strong>{strangers[0].device_name}</strong> is {wireless ? "nearby" : "on the cable"} and not paired yet.</>
              : `${strangers.length} computers ${wireless ? "nearby" : "on the cable"} are not paired yet.`}
          </span>
          <Button kind="primary" onClick={() => go("computers")}>Pair</Button>
        </div>
      )}
    </section>
  );
}
