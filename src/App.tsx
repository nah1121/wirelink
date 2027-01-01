import { ArrowLeftRight, FolderSearch, History, Laptop, Monitor, Moon, Settings2, Sun } from "lucide-react";
import { Component, useEffect, useRef, useState, type ReactNode } from "react";
import { onFileDrop } from "./api";
import { Loader, LogoMark } from "./components/Logo";
import { Button, Toasts } from "./components/ui";
import { FolderDialog } from "./dialogs/FolderDialog";
import { IncomingDialog } from "./dialogs/IncomingDialog";
import { OutboxDialog } from "./dialogs/OutboxDialog";
import { PairingDialog } from "./dialogs/PairingDialog";
import { AccessPage, accessDone } from "./pages/AccessPage";
import { ComputersPage } from "./pages/ComputersPage";
import { FilesPage } from "./pages/FilesPage";
import { HistoryPage } from "./pages/HistoryPage";
import { SettingsPage } from "./pages/SettingsPage";
import { TransferPage } from "./pages/TransferPage";
import { WelcomePage } from "./pages/WelcomePage";
import { isPhone, useBack, usePhoneStatus } from "./phone";
import { AppProvider, useApp, type Page } from "./state";
import { loadAccent, loadTheme, saveAndApply, type ThemeChoice } from "./theme";

const PAGES: { id: Page; name: string; icon: typeof History }[] = [
  { id: "transfer", name: "Transfer", icon: ArrowLeftRight },
  { id: "files", name: "Files", icon: FolderSearch },
  { id: "computers", name: "Computers", icon: Laptop },
  { id: "history", name: "History", icon: History },
  { id: "settings", name: "Settings", icon: Settings2 },
];
const THEMES: { id: ThemeChoice; name: string; icon: typeof Sun }[] = [
  { id: "system", name: "Match system", icon: Monitor },
  { id: "light", name: "Light", icon: Sun },
  { id: "dark", name: "Dark", icon: Moon },
];

export default function App() {
  return (
    <Guard>
      <AppProvider
        splash={(error) => (
          <main className="welcome">
            {error ? <Broken message={error} /> : <Loader label="Starting WireLink" />}
          </main>
        )}
      >
        <Shell />
      </AppProvider>
    </Guard>
  );
}

function Shell() {
  const { page, go, settings, peers, transfers, update } = useApp();
  const main = useRef<HTMLElement>(null);
  const [theme, setTheme] = useState(loadTheme);
  const phone = usePhoneStatus();
  const [allowed, setAllowed] = useState(accessDone);
  useBack(0, () => {
    if (!settings.onboarded || page === "transfer") return false;
    go("transfer");
    return true;
  });
  useEffect(() => {
    main.current?.scrollTo(0, 0);
  }, [page]);

  const strangers = peers.filter((p) => !p.trusted).length;
  const running = transfers.filter((t) => ["active", "preparing", "awaiting_approval", "queued", "waiting_for_peer"].includes(t.state)).length;
  const badge = (p: Page) => (p === "computers" ? strangers : p === "transfer" ? running : p === "settings" && update ? 1 : 0);

  // Without access to the files nothing works, also when it was taken away later.
  if (isPhone && (!phone?.files || !allowed)) {
    return <>{phone && <AccessPage status={phone} onDone={() => setAllowed(true)} />}<Toasts /></>;
  }
  return (
    <>
      {!settings.onboarded ? <WelcomePage /> : (
        <div className="shell">
          <aside>
            <div className="brand"><LogoMark size={30} /><span>WireLink</span></div>
            <nav aria-label="Main">
              {PAGES.map(({ id, name, icon: Icon }) => (
                <button key={id} type="button" aria-current={page === id ? "page" : undefined} title={name} onClick={() => go(id)}>
                  <Icon size={18} aria-hidden />
                  <span>{name}</span>
                  {badge(id) > 0 && <em aria-label={`${badge(id)} ${id === "computers" ? "not paired" : id === "settings" ? "update available" : "running"}`}>{badge(id)}</em>}
                </button>
              ))}
            </nav>
            {!isPhone && <div className="theme-switch" role="group" aria-label="Theme">
              {THEMES.map(({ id, name, icon: Icon }) => (
                <button key={id} type="button" title={name} aria-label={name} aria-pressed={theme === id} onClick={() => { setTheme(id); saveAndApply(id, loadAccent()); }}>
                  <Icon size={16} aria-hidden />
                </button>
              ))}
            </div>}
          </aside>
          <main ref={main}>
            <div className="content">
              {page === "transfer" && <TransferPage />}
              {page === "files" && <FilesPage />}
              {page === "computers" && <ComputersPage />}
              {page === "history" && <HistoryPage />}
              {page === "settings" && <SettingsPage />}
            </div>
          </main>
          <DropOverlay />
        </div>
      )}
      <OutboxDialog />
      <PairingDialog />
      <FolderDialog />
      <IncomingDialog />
      <Toasts />
    </>
  );
}

function DropOverlay() {
  const { target, send } = useApp();
  const [over, setOver] = useState(false);
  useEffect(
    () =>
      onFileDrop((e) => {
        setOver(e.type === "over");
        if (e.type !== "drop" || e.paths.length === 0) return;
        void send(e.paths);
      }),
    [send],
  );
  if (!over) return null;
  return (
    <div className={`drop-overlay ${target ? "" : "off"}`}>
      <LogoMark size={96} />
      <strong>{target ? `Drop to send to ${target.name}${target.online ? "" : " when it is connected"}` : "Pair a computer first"}</strong>
    </div>
  );
}

function Broken({ message }: { message: string }) {
  return (
    <>
      <LogoMark size={72} />
      <h1>Something went wrong</h1>
      <p>{message}</p>
      <p>Your transfers keep running in the background.</p>
      <Button kind="primary" onClick={() => location.reload()}>Reload window</Button>
    </>
  );
}

/** Shows a way out instead of an empty window if the interface ever crashes. */
class Guard extends Component<{ children: ReactNode }, { error: string | null }> {
  state = { error: null as string | null };
  static getDerivedStateFromError(e: unknown) {
    return { error: String(e) };
  }
  render() {
    return this.state.error === null ? this.props.children : <main className="welcome"><Broken message={this.state.error} /></main>;
  }
}
