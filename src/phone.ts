import { useEffect, useRef, useState } from "react";
import { api } from "./api";

/** Android. `npm run dev` in a browser shows it with ?phone. */
export const isPhone = /Android/.test(navigator.userAgent) || (import.meta.env.DEV && new URLSearchParams(location.search).has("phone"));
/** How the interface calls the thing it runs on. */
export const here = isPhone ? "this device" : "this computer";
export const Here = isPhone ? "This device" : "This computer";

if (isPhone) document.documentElement.dataset.phone = "";

/** What Android allows. `usb` means that a cable to a computer is plugged in. */
export interface PhoneStatus {
  files: boolean;
  notifications: boolean;
  battery: boolean;
  /** Nothing of Android is on top of WireLink, such as a question or a settings screen. */
  front: boolean;
  usb: boolean;
}

/** Looks again when the user comes back from Android's settings, and every few seconds. */
export function usePhoneStatus(every = 3000): PhoneStatus | null {
  const [status, setStatus] = useState<PhoneStatus | null>(null);
  useEffect(() => {
    if (!isPhone) return;
    const look = () => {
      if (!document.hidden) void api.phoneStatus().then((s) => setStatus((old) => (JSON.stringify(old) === JSON.stringify(s) ? old : s)), () => {});
    };
    look();
    const t = window.setInterval(look, every);
    document.addEventListener("visibilitychange", look);
    return () => {
      window.clearInterval(t);
      document.removeEventListener("visibilitychange", look);
    };
  }, [every]);
  return status;
}

// ---- the back button ----

type Back = { level: number; run: () => boolean };
const backs = new Set<Back>();
declare global {
  interface Window { wirelinkBack?: () => boolean }
}
/** Called by Android. False leaves the app. */
window.wirelinkBack = () => [...backs].reverse().sort((a, b) => b.level - a.level).some((b) => b.run());

/** What the back button does here. Higher levels go first: windows 2, a folder 1, a page 0. */
export function useBack(level: number, run: () => boolean) {
  const latest = useRef(run);
  latest.current = run;
  useEffect(() => {
    const b = { level, run: () => latest.current() };
    backs.add(b);
    return () => void backs.delete(b);
  }, [level]);
}

// ---- choosing a folder ----

export interface FolderQuestion {
  title: string;
  answer: (path: string | null) => void;
}
let ask: ((q: FolderQuestion) => void) | null = null;
export const onFolderQuestion = (f: typeof ask) => { ask = f; };
/** Android's own folder picker refuses the Download folder and whole storages, so WireLink has one. */
export const askFolder = (title: string) => new Promise<string | null>((answer) => (ask ? ask({ title, answer }) : answer(null)));
