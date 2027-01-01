import { api } from "../api";
import { cableName, linkLimit } from "../format";
import { Here, isPhone, usePhoneStatus } from "../phone";
import { useApp } from "../state";
import { ModeSwitch } from "./ModeSwitch";
import { DeviceIcon, DevicePicker } from "./Select";
import { Button } from "./ui";
import { PeerProblem } from "./PeerProblem";

/** The two computers and the connection between them, drawn like the WireLink mark. */
export function LinkBar() {
  const { settings, target, targets, diag, transfers, peers, go, fail } = useApp();
  const phone = usePhoneStatus();
  const tethered = diag?.active_interfaces.some((a) => a.kind === "phone_usb");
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

  const theirs = `pc theirs ${blocked ? "off blocked" : on ? "" : "off"}`;
  const them = (
    <>
      <DeviceIcon os={target?.os} size={22} />
      <span className="pc-text">
        <strong>{target?.name ?? "Other device"}</strong>
        <small>{target ? word : "Not paired yet"}</small>
      </span>
    </>
  );

  return (
    <section className="linkbar" aria-label="Connection">
      <ModeSwitch />
      <div className={`link ${on && !blocked ? "on" : ""} ${out ? "out" : ""} ${into ? "into" : ""}`}>
        <div className="pc mine">
          <DeviceIcon os={isPhone ? "android" : ""} size={22} />
          <span className="pc-text">
            <strong>{settings.device_name}</strong>
            <small>{Here}</small>
          </span>
        </div>
        <div className="wire">
          <span className="wire-line" aria-hidden />
          <span className="wire-label" role="status">{label}</span>
        </div>
        {targets.length > 1 ? (
          <DevicePicker className={theirs}>{them}</DevicePicker>
        ) : (
          <div className={theirs}>{them}</div>
        )}
      </div>
      {on && diag?.status === "listener_failed" && (
        <div className="notice warn column" role="alert">
          <strong>{diag.headline}</strong>
          <ul>{diag.recommendations.map((r) => <li key={r}>{r}</li>)}</ul>
        </div>
      )}
      {phone?.usb && !tethered && (
        <div className="notice">
          <span>A USB cable to a computer is plugged in. To send files over it, turn on <strong>USB tethering</strong>. The computer may then also use the internet of this device.</span>
          <Button onClick={() => api.phoneSettings("tethering").catch(fail)}>Open settings</Button>
        </div>
      )}
      {target?.peer && <PeerProblem peer={target.peer} />}
      {!on && diag && diag.status !== "ready" && (
        <ul className="tips">{diag.recommendations.map((r) => <li key={r}>{r}</li>)}</ul>
      )}
      {!on && diag?.status === "ready" && target && (
        <ul className="tips">
          <li>Check that {target.name} is awake and WireLink is open on it{wireless ? ", also set to Wireless" : ""}.</li>
          {wireless && <li>Both must be on the same network. Guest networks often keep them apart.</li>}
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
