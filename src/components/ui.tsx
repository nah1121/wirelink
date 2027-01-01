import { X } from "lucide-react";
import { useEffect, useId, useRef, type ButtonHTMLAttributes, type ReactNode } from "react";
import { useBack } from "../phone";
import { useApp } from "../state";

type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & { kind?: "primary" | "danger" | "quiet"; icon?: ReactNode };

export function Button({ kind, icon, children, className = "", ...rest }: ButtonProps) {
  return (
    <button type="button" className={`btn ${kind ?? ""} ${children ? "" : "icon-only"} ${className}`} {...rest}>
      {icon}
      {children && <span>{children}</span>}
    </button>
  );
}

/** A modal window. The browser's own <dialog> keeps focus inside and gives it back afterwards. */
export function Dialog({ title, onClose, children, actions, wide }: {
  title: string;
  /** Called by Escape and the close button; leave out when an answer is required. */
  onClose?: () => void;
  children: ReactNode;
  actions?: ReactNode;
  wide?: boolean;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const id = useId();
  useBack(2, () => {
    onClose?.();
    return true;
  });
  useEffect(() => {
    const d = ref.current!;
    if (!d.open) d.showModal();
    // React's autoFocus runs before the dialog is visible, where it does nothing.
    d.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    return () => d.close();
  }, []);
  return (
    <dialog
      ref={ref}
      className={wide ? "wide" : ""}
      aria-labelledby={id}
      onCancel={(e) => {
        e.preventDefault();
        onClose?.();
      }}
      onKeyDown={(e) => {
        // Browsers close on a second Escape even when the first was prevented.
        if (e.key === "Escape") {
          e.preventDefault();
          onClose?.();
        }
      }}
    >
      <header>
        <h2 id={id}>{title}</h2>
        {onClose && <Button kind="quiet" icon={<X size={18} />} aria-label="Close" onClick={onClose} />}
      </header>
      <div className="dialog-body">{children}</div>
      {actions && <footer>{actions}</footer>}
      {/* An open dialog blocks the rest of the page, so messages have to show up inside it. */}
      <Toasts />
    </dialog>
  );
}

export function Toggle({ label, hint, on, onChange, disabled }: {
  label: string;
  hint?: string;
  on: boolean;
  onChange: (v: boolean) => void;
  disabled?: boolean;
}) {
  const id = useId();
  return (
    <div className="row">
      <div className="row-text">
        <span id={id}>{label}</span>
        {hint && <small id={`${id}h`}>{hint}</small>}
      </div>
      <button
        type="button"
        role="switch"
        className="switch"
        aria-checked={on}
        aria-labelledby={id}
        aria-describedby={hint ? `${id}h` : undefined}
        disabled={disabled}
        onClick={() => onChange(!on)}
      />
    </div>
  );
}

export function Row({ label, hint, children }: { label: ReactNode; hint?: ReactNode; children?: ReactNode }) {
  return (
    <div className="row">
      <div className="row-text">
        <span>{label}</span>
        {hint && <small>{hint}</small>}
      </div>
      {children && <div className="row-actions">{children}</div>}
    </div>
  );
}

export function Empty({ title, children, action }: { title: string; children?: ReactNode; action?: ReactNode }) {
  return (
    <div className="empty">
      <strong>{title}</strong>
      {children && <p>{children}</p>}
      {action}
    </div>
  );
}

export function Toasts() {
  const { toasts, dropToast } = useApp();
  return (
    <div className="toasts">
      {[true, false].map((bad) => (
        <div key={String(bad)} aria-live={bad ? "assertive" : "polite"}>
          {toasts.filter((t) => t.bad === bad).map((t) => (
            <div key={t.id} className={`toast ${bad ? "bad" : ""}`}>
              <span>{t.text}</span>
              <Button kind="quiet" icon={<X size={16} />} aria-label="Dismiss" onClick={() => dropToast(t.id)} />
            </div>
          ))}
        </div>
      ))}
    </div>
  );
}
