import { useEffect, useState } from "react";
import { api, on, pickFolder, pickReportPath } from "../api";
import { ModeSwitch } from "../components/ModeSwitch";
import { Button, Dialog, Row, Toggle } from "../components/ui";
import { bytes, files } from "../format";
import { Here, here, isPhone, usePhoneStatus } from "../phone";
import { useApp } from "../state";
import { loadAccent, loadTheme, saveAndApply, type AccentChoice, type ThemeChoice } from "../theme";
import type { Amount, DuplicatePolicy, Settings } from "../types";
import { Select } from "../components/Select";

const ACCENTS: { id: AccentChoice; name: string }[] = [
  { id: "sky", name: "Blue" }, { id: "green", name: "Green" }, { id: "violet", name: "Violet" }, { id: "orange", name: "Orange" },
];

export function SettingsPage() {
  const { settings: s, setSettings, fail, say, os, version } = useApp();
  const [name, setName] = useState(s.device_name);
  const [accent, setAccent] = useState(loadAccent);
  const [left, setLeft] = useState<Amount | null>(null);
  const [licences, setLicences] = useState<string | null>(null);
  useEffect(() => { api.leftovers().then(setLeft, () => {}); }, []);

  const save = (patch: Partial<Settings>) => api.updateSettings(patch).then(setSettings, fail);
  const folder = (key: "download_dir" | "shared_dir", title: string) =>
    pickFolder(title).then((p) => (p ? save({ [key]: p }) : undefined), fail);

  return (
    <>
      <header className="page-head"><h1>Settings</h1></header>

      <section>
        <h2>{Here}</h2>
        <div className="group">
          <form className="row" onSubmit={(e) => { e.preventDefault(); void save({ device_name: name }).then(() => say("Name saved.")); }}>
            <label className="row-text" htmlFor="pcname"><span>Name</span><small>Shown on the other computers</small></label>
            <div className="row-actions">
              <input id="pcname" type="text" maxLength={64} value={name} onChange={(e) => setName(e.target.value)} />
              <button type="submit" className="btn" disabled={!name.trim() || name.trim() === s.device_name}>Save</button>
            </div>
          </form>
          <Row label="Received files" hint={s.download_dir}>
            <Button onClick={() => api.openFolder("download").catch(fail)}>Open</Button>
            <Button onClick={() => folder("download_dir", "Save received files in")}>Change</Button>
          </Row>
          <Row label="Shared folder" hint={s.shared_dir}>
            <Button onClick={() => api.openFolder("shared").catch(fail)}>Open</Button>
            <Button onClick={() => folder("shared_dir", "Share this folder with paired computers")}>Change</Button>
          </Row>
          {s.shared_warning && <div className="notice warn">{s.shared_warning}</div>}
        </div>
      </section>

      <section>
        <h2>Connection</h2>
        <ModeSwitch />
        {s.mode === "wireless" && (
          <div className="group">
            <Toggle
              label="Let new computers find this one"
              hint={isPhone ? "Only while WireLink is on the screen. Paired computers always find it. Turn this off on public Wi-Fi."
                : "Off hides its name from others on the network and refuses pairing there. Paired computers still find it. Turn this off on public Wi-Fi."}
              on={s.discoverable}
              onChange={(v) => save({ discoverable: v })}
            />
          </div>
        )}
      </section>

      <section>
        <h2>Receiving</h2>
        <div className="group">
          <Toggle label="Accept files from every paired computer without asking" on={s.auto_accept} onChange={(v) => save({ auto_accept: v })} />
          <Toggle
            label="Resume by itself after an interruption"
            hint={s.auto_resume ? "When the cable is pulled or the Wi-Fi drops, receiving goes on as soon as the connection is back"
              : "When the cable is pulled or the Wi-Fi drops, receiving stays paused until someone presses Resume"}
            on={s.auto_resume}
            onChange={(v) => save({ auto_resume: v })}
          />
          <div className="row">
            <span className="row-text"><span>If a file already exists</span></span>
            <Select<DuplicatePolicy>
              label="If a file already exists"
              value={s.duplicate_policy}
              onChange={(v) => save({ duplicate_policy: v })}
              choices={[
                { value: "rename", label: "Keep both", hint: "The new one gets a number" },
                { value: "replace", label: "Replace it", hint: "The old one is gone" },
                { value: "skip", label: "Skip the new one", hint: "Nothing changes" },
              ]}
            />
          </div>
          <Toggle label="Notifications" hint="When files or texts arrive and when someone needs an answer" on={s.notifications} onChange={(v) => save({ notifications: v })} />
          {!!left?.files && (
            <Row label="Unfinished files" hint={`${files(left.files)} (${bytes(left.bytes)}) left over from transfers that are no longer in the list`}>
              <Button onClick={() => api.cleanLeftovers().then((r) => { setLeft(null); say(`${bytes(r.bytes)} freed.`); }, fail)}>Delete</Button>
            </Row>
          )}
        </div>
      </section>

      <section>
        <h2>App</h2>
        <div className="group">
          {isPhone ? <PhoneRows /> : <>
          <Toggle
            label={os === "windows" ? "Start with Windows" : "Start when I sign in"}
            hint={`Starts in the ${os === "macos" ? "menu bar" : "tray"}, ready to receive`}
            on={s.start_with_windows}
            onChange={(v) => save({ start_with_windows: v })}
          />
          <Toggle
            label={`Keep running in the ${os === "macos" ? "menu bar" : "tray"} when the window is closed`}
            hint="Off means closing the window quits WireLink"
            on={s.close_to_tray}
            onChange={(v) => save({ close_to_tray: v })}
          />
          </>}
          <fieldset className="row">
            <legend className="row-text">Accent color</legend>
            <div className="swatches">
              {ACCENTS.map((a) => (
                <label key={a.id} className={`swatch ${a.id}`} title={a.name}>
                  <input type="radio" name="accent" checked={accent === a.id} onChange={() => { setAccent(a.id); saveAndApply(loadTheme(), a.id); }} />
                  <span className="sr-only">{a.name}</span>
                </label>
              ))}
            </div>
          </fieldset>
          <Toggle label="Keep a history of transfers" hint={`Stored only on ${here}`} on={s.history_enabled} onChange={(v) => save({ history_enabled: v })} />
        </div>
      </section>

      <section>
        <h2>About and help</h2>
        <div className="group">
          {isPhone ? <Row label={`WireLink ${version}`} hint="New versions are at github.com/nah1121/wirelink/releases. Install them over this one; your settings stay." /> : <Updates />}
          <Row label="Setup guide" hint="The steps for connecting another computer"><Button onClick={() => save({ onboarded: false })}>Show</Button></Row>
          <Row label="Support report" hint="A text file with connection details and recent messages from the app. It lists computer names and cable addresses, not the contents of your files. Read it before you send it to anyone.">
            <Button onClick={() => (isPhone ? Promise.resolve(`${s.download_dir}/wirelink-report.txt`) : pickReportPath()).then((p) => (p ? api.saveReport(p).then(() => say(isPhone ? `Saved as ${p}` : "Report saved.")) : undefined)).catch(fail)}>Save report</Button>
          </Row>
          <Row label="Licence" hint="Free for noncommercial use (PolyForm Noncommercial 1.0.0). For commercial use, ask first at github.com/nah1121/wirelink." />
          <Row label="Open source licences" hint={`WireLink ${version} includes open source software`}>
            <Button onClick={() => fetch("/THIRD_PARTY_NOTICES.txt").then((r) => r.text()).then((t) => (t.trimStart().startsWith("<") ? Promise.reject() : setLicences(t))).catch(() => fail("The licence list is only included in released versions."))}>Show</Button>
          </Row>
        </div>
      </section>
      {licences !== null && <Dialog wide title="Open source licences" onClose={() => setLicences(null)}><pre className="licences">{licences}</pre></Dialog>}
    </>
  );
}

/** What Android can take away again, and the theme, which computers have in the side bar. */
function PhoneRows() {
  const { fail } = useApp();
  const phone = usePhoneStatus();
  const [theme, setTheme] = useState(loadTheme);
  const open = (what: string) => () => void api.phoneSettings(what).catch(fail);
  return (
    <>
      <div className="row">
        <span className="row-text"><span>Theme</span></span>
        <Select<ThemeChoice>
          label="Theme"
          value={theme}
          onChange={(t) => { setTheme(t); saveAndApply(t, loadAccent()); }}
          choices={[{ value: "system", label: "Match system" }, { value: "light", label: "Light" }, { value: "dark", label: "Dark" }]}
        />
      </div>
      <Row label="Receiving in the background" hint="WireLink stays on after you leave it. To end it, press Stop in its notification. It does not start by itself after a restart of this device." />
      {phone && !phone.notifications && <Row label="Notifications are off" hint="You will not see questions from other computers"><Button onClick={open("notifications")}>Allow</Button></Row>}
      {phone && !phone.battery && <Row label="Android may stop WireLink" hint="While the screen is off, to save battery"><Button onClick={open("battery")}>Keep running</Button></Row>}
      <Row label="USB tethering" hint="Lets WireLink use a USB cable to a computer. Plug in the cable first."><Button onClick={open("tethering")}>Open settings</Button></Row>
    </>
  );
}

function Updates() {
  const { version, fail, update: found, setUpdate: setFound, installing, setInstalling } = useApp();
  const [state, setState] = useState<"idle" | "checking" | "none">("idle");
  const [error, setError] = useState("");
  const [got, setGot] = useState<[number, number | null]>([0, null]);
  useEffect(() => on<[number, number | null]>("update-progress", setGot), []);

  const check = () => {
    setState("checking");
    setError("");
    api.checkForUpdate().then(
      (u) => { setFound(u); setState(u ? "idle" : "none"); },
      (e) => { setError(String(e)); setState("idle"); },
    );
  };
  const install = () => {
    setInstalling(true);
    setError("");
    setGot([0, null]);
    api.installUpdate().catch((e) => { setError(String(e)); setInstalling(false); fail(e); });
  };
  const hint = installing ? (got[1] ? `Downloading, ${bytes(got[0])} of ${bytes(got[1])}` : "Downloading")
    : found ? `Version ${found.version} is available. WireLink restarts to install it.`
    : state === "none" ? "This is the newest version."
    : "WireLink asks GitHub for new versions. It uses the internet for nothing else.";
  return (
    <>
      <Row label={`WireLink ${version}`} hint={<span role="status">{hint}</span>}>
        {found ? <Button kind="primary" disabled={installing} onClick={install}>{installing ? "Installing…" : `Install ${found.version}`}</Button>
          : <Button disabled={state === "checking"} onClick={check}>{state === "checking" ? "Checking…" : "Check for updates"}</Button>}
      </Row>
      {found?.notes && <pre className="notes">{found.notes}</pre>}
      {error && <div className="notice warn" role="alert">{error}</div>}
    </>
  );
}
