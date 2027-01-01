import { Check, ChevronDown, Laptop, Plus, Smartphone } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { cableName } from "../format";
import { useBack } from "../phone";
import { useApp, type TargetPc } from "../state";

export interface Choice<T extends string> {
  value: T;
  label: string;
  hint?: string;
  icon?: ReactNode;
  /** Draws the icon and hint in the color of a connected device. */
  on?: boolean;
}

interface SelectProps<T extends string> {
  label: string;
  value: T;
  choices: Choice<T>[];
  onChange: (v: T) => void;
  /** What the closed control shows, and its class. Without it, it looks like a field. */
  children?: ReactNode;
  className?: string;
  /** Below the choices, for something that is not one of them. */
  more?: { label: string; icon?: ReactNode; run: () => void };
}

/** A list to choose from. It opens next to its button, or from the bottom edge on a narrow screen. */
export function Select<T extends string>({ label, value, choices, onChange, children, className = "select", more }: SelectProps<T>) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const now = choices.find((c) => c.value === value);
  return (
    <>
      <button ref={button} type="button" className={className} aria-haspopup="listbox" aria-expanded={open} aria-label={`${label}: ${now?.label ?? ""}${now?.hint ? `, ${now.hint}` : ""}`} onClick={() => setOpen(true)}>
        {children ?? <span>{now?.label}</span>}
        <ChevronDown className="chevron" size={16} aria-hidden />
      </button>
      {open && <List label={label} value={value} choices={choices} more={more} anchor={button.current!} onClose={() => setOpen(false)} onChange={onChange} />}
    </>
  );
}

function List<T extends string>({ label, value, choices, more, anchor, onClose, onChange }: Pick<SelectProps<T>, "label" | "value" | "choices" | "more" | "onChange"> & { anchor: HTMLElement; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  const id = useId();
  const typed = useRef({ text: "", at: 0 });
  const [sheet] = useState(() => window.innerWidth < 640);
  useBack(3, () => {
    onClose();
    return true;
  });
  useLayoutEffect(() => {
    const d = ref.current!;
    d.showModal();
    if (!sheet) {
      const a = anchor.getBoundingClientRect();
      const gap = 6, edge = 12;
      d.style.minWidth = `${Math.max(a.width, 220)}px`;
      const below = window.innerHeight - a.bottom - gap - edge, above = a.top - gap - edge;
      const up = d.offsetHeight > below && above > below;
      d.style.maxHeight = `${up ? above : below}px`;
      // Lined up with the right edge of its button, where the arrow is.
      d.style.left = `${Math.max(edge, Math.min(a.right, window.innerWidth - edge) - d.offsetWidth)}px`;
      d.style.top = `${up ? a.top - gap - d.offsetHeight : a.bottom + gap}px`;
    }
    (d.querySelector<HTMLElement>('[aria-selected="true"]') ?? d.querySelector<HTMLElement>("button"))?.focus();
    return () => {
      d.close();
      anchor.focus({ preventScroll: true });
    };
  }, []);
  useEffect(() => {
    window.addEventListener("resize", onClose);
    return () => window.removeEventListener("resize", onClose);
  }, []);

  const keys = (e: KeyboardEvent) => {
    const all = [...ref.current!.querySelectorAll<HTMLElement>("button")];
    const at = all.indexOf(document.activeElement as HTMLElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[e.key];
    if (to !== undefined) {
      e.preventDefault();
      all[(to + all.length) % all.length].focus();
    } else if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault();
      onClose();
    } else if (e.key.length === 1 && e.key !== " " && !e.ctrlKey && !e.metaKey && !e.altKey) {
      // Typing the start of a name jumps to it.
      const t = typed.current;
      t.text = (e.timeStamp - t.at < 700 ? t.text : "") + e.key.toLowerCase();
      t.at = e.timeStamp;
      const i = choices.findIndex((c) => c.label.toLowerCase().startsWith(t.text));
      if (i >= 0) all[i].focus();
    }
  };
  const pick = (run: () => void) => () => {
    onClose();
    run();
  };
  return (
    <dialog
      ref={ref}
      className={sheet ? "menu sheet" : "menu"}
      aria-labelledby={id}
      onKeyDown={keys}
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
      onClick={(e) => {
        const r = ref.current!.getBoundingClientRect();
        const inside = e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
        if (e.target === ref.current && !inside) onClose();
      }}
    >
      <h2 id={id} className={sheet ? "" : "sr-only"}>{label}</h2>
      <div role="listbox" aria-labelledby={id}>
        {choices.map((c) => (
          <button key={c.value} type="button" role="option" aria-selected={c.value === value} className={c.on ? "on" : ""} onClick={pick(() => c.value !== value && onChange(c.value))}>
            {c.icon && <span className="menu-icon">{c.icon}</span>}
            <span className="menu-text">
              <span>{c.label}</span>
              {c.hint && <small>{c.hint}</small>}
            </span>
            {c.value === value && <Check size={18} aria-hidden />}
          </button>
        ))}
      </div>
      {more && (
        <button type="button" className="menu-more" onClick={pick(more.run)}>
          {more.icon && <span className="menu-icon">{more.icon}</span>}
          <span className="menu-text">{more.label}</span>
        </button>
      )}
    </dialog>
  );
}

export const DeviceIcon = ({ os, size = 20 }: { os?: string; size?: number }) =>
  os === "android" ? <Smartphone size={size} aria-hidden /> : <Laptop size={size} aria-hidden />;

export const deviceWord = (t: TargetPc) => {
  if (!t.online) return "Offline";
  if (["refused", "timed_out", "unreachable"].includes(t.peer!.reachability)) return "Cannot be reached";
  return `Connected, ${t.peer!.cable_kind === "wifi" ? "Wi-Fi" : cableName[t.peer!.cable_kind]}`;
};

/** Switches the paired device that everything in the window is about. */
export function DevicePicker({ children, className }: { children?: ReactNode; className?: string }) {
  const { targets, target, setTarget, go } = useApp();
  return (
    <Select
      label="Connect to"
      value={target?.id ?? ""}
      onChange={setTarget}
      className={className}
      choices={targets.map((t) => ({ value: t.id, label: t.name, hint: deviceWord(t), icon: <DeviceIcon os={t.os} />, on: deviceWord(t).startsWith("Connected") }))}
      more={{ label: "Pair another device", icon: <Plus size={20} aria-hidden />, run: () => go("computers") }}
    >
      {children}
    </Select>
  );
}
