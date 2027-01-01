import type { CableKind } from "./types";

const UNITS = ["B", "KB", "MB", "GB", "TB"];

export function bytes(n: number): string {
  let i = 0;
  while (n >= 1000 && i < UNITS.length - 1) {
    n /= 1000;
    i++;
  }
  return `${i === 0 ? n : n.toFixed(n < 10 ? 1 : 0)} ${UNITS[i]}`;
}

export const count = (n: number) => n.toLocaleString();

export const files = (n: number) => (n === 1 ? "1 file" : `${count(n)} files`);

export function timeLeft(s: number): string {
  // The further away, the rougher: an estimate that changes every second looks wrong even if it is not.
  if (s < 8) return "A few seconds left";
  if (s <= 55) return `About ${Math.ceil(s / 5) * 5} seconds left`;
  const min = s < 600 ? Math.ceil(s / 60) : Math.ceil(s / 300) * 5;
  if (min < 60) return `About ${min} min left`;
  if (min >= 24 * 60) return "More than a day left";
  const [h, m] = [Math.floor(min / 60), min % 60];
  return `About ${h} h${m ? ` ${m} min` : ""} left`;
}

export function when(epoch: number): string {
  if (!epoch) return "";
  const d = new Date(epoch * 1000);
  const now = new Date();
  const time = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  if (d.toDateString() === now.toDateString()) return `Today, ${time}`;
  const y = new Date(now);
  y.setDate(now.getDate() - 1);
  if (d.toDateString() === y.toDateString()) return `Yesterday, ${time}`;
  return d.toLocaleDateString([], { day: "numeric", month: "short", year: "numeric" });
}

export function osName(os: string): string {
  return { windows: "Windows", macos: "macOS", linux: "Linux", android: "Android" }[os] ?? "";
}

export const cableName = {
  usb4_thunderbolt: "USB4 / Thunderbolt cable",
  direct_ethernet: "Ethernet cable",
  usb_ethernet_adapter: "USB network adapter",
  unknown_wired: "Cable",
  phone_usb: "USB cable",
  home_network: "Network cable to the router",
  wifi: "Wi-Fi",
} as const;

/** What a cable carries at best, after network overhead. Wi-Fi never reaches its link speed, so that is named as such. */
export const linkLimit = (kind: CableKind, mbps: number | null) =>
  !mbps ? "" : kind === "wifi" ? `${linkSpeed(mbps)} link` : `up to ${bytes((mbps * 1e6 * 0.94) / 8)}/s`;

export function linkSpeed(mbps: number | null): string {
  if (!mbps) return "";
  return mbps >= 1000 ? `${+(mbps / 1000).toFixed(1)} Gb/s` : `${mbps} Mb/s`;
}
