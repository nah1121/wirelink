import { api } from "../api";
import { Loader } from "../components/Logo";
import { Button, Dialog, Toggle } from "../components/ui";
import { useApp } from "../state";

export function PairingDialog() {
  const { pairing: p, closePairing, fail, settings, setTarget, devices, setDevices } = useApp();
  if (!p) return null;
  const answer = (ok: boolean) => api.respondPairing(p.session_id, ok).catch(fail);
  const giveUp = () => { void answer(false); closePairing(); };

  if (p.stage === "done" || p.stage === "failed") {
    const ok = p.stage === "done";
    const done = () => {
      if (ok) setTarget(p.device_id);
      closePairing();
    };
    return (
      <Dialog key="end" title={ok ? `Paired with ${p.peer_name}` : "Not paired"} onClose={done} actions={<Button data-autofocus kind="primary" onClick={done}>Done</Button>}>
        <p>{ok ? "You can send files both ways now. The computers find each other by themselves whenever they are connected." : p.message ?? "Pairing was stopped. Nothing was changed."}</p>
        {ok && !settings.auto_accept && (
          <div className="group">
            <Toggle
              label="This is my own computer"
              hint="Its files arrive without asking. Set this on both computers. You can change it later under Computers."
              on={devices.find((d) => d.device_id === p.device_id)?.auto_accept ?? false}
              onChange={(v) => api.updateDevice(p.device_id, { auto_accept: v }).then(setDevices, fail)}
            />
          </div>
        )}
      </Dialog>
    );
  }
  if (p.stage === "connecting") {
    return (
      <Dialog key="busy" title={`Pair with ${p.peer_name}`} onClose={giveUp}>
        <Loader compact label={`Contacting ${p.peer_name}`} />
      </Dialog>
    );
  }
  const waiting = p.stage === "waiting";
  return (
    <Dialog
      key="compare"
      title={p.incoming ? `${p.peer_name} wants to pair` : `Pair with ${p.peer_name}`}
      onClose={giveUp}
      actions={
        waiting ? <Button onClick={giveUp}>Stop pairing</Button> : (
          <>
            <Button data-autofocus onClick={() => answer(false)}>They do not match</Button>
            <Button kind="primary" onClick={() => answer(true)}>The codes match</Button>
          </>
        )
      }
    >
      <p>Look at both screens. {settings.device_name} and {p.peer_name} must show the same code.</p>
      <div className="code" aria-label={`Code ${p.code?.split("").join(" ")}`}>{p.code}</div>
      {p.replaces && (
        <p className="notice warn">
          You paired a computer with this name before, and it looks different now. That is normal if WireLink or the
          system was reinstalled there. If not, do not continue.
        </p>
      )}
      {waiting ? <p role="status">Waiting for someone to confirm on {p.peer_name}.</p>
        : <p>If the codes differ, or you did not expect this, stop here. A paired computer can send you files and open your shared folder.</p>}
    </Dialog>
  );
}
