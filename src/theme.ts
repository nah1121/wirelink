import { api } from "./api";
import { isPhone } from "./phone";

export type ThemeChoice = "system" | "light" | "dark";
export type AccentChoice = "sky" | "green" | "violet" | "orange";

const THEME_KEY = "wirelink.theme";
const ACCENT_KEY = "wirelink.accent";

export function loadTheme(): ThemeChoice {
  const v = localStorage.getItem(THEME_KEY);
  if (v === "oled") return "dark"; // the old black theme is now the one dark theme
  return v === "dark" || v === "light" ? v : "system";
}

export function loadAccent(): AccentChoice {
  const v = localStorage.getItem(ACCENT_KEY);
  return v === "green" || v === "violet" || v === "orange" ? v : "sky";
}

/** Set the <html> attributes the stylesheet reads. "system" follows the OS light/dark setting. */
export function applyTheme(theme: ThemeChoice, accent: AccentChoice): void {
  const resolved =
    theme === "system"
      ? window.matchMedia("(prefers-color-scheme: light)").matches
        ? "light"
        : "dark"
      : theme;
  document.documentElement.dataset.theme = resolved;
  document.documentElement.dataset.accent = accent;
  if (isPhone) void api.phoneLook(resolved === "dark").catch(() => {});
}

export function saveAndApply(theme: ThemeChoice, accent: AccentChoice): void {
  localStorage.setItem(THEME_KEY, theme);
  localStorage.setItem(ACCENT_KEY, accent);
  applyTheme(theme, accent);
}

/** Apply the saved theme at startup and keep "system" in step with the OS. */
export function initTheme(): void {
  applyTheme(loadTheme(), loadAccent());
  window
    .matchMedia("(prefers-color-scheme: light)")
    .addEventListener("change", () => applyTheme(loadTheme(), loadAccent()));
}
