/** The WireLink mark: two tiles joined by a two-way arrow. Same artwork as branding/logo.svg. */
export function LogoMark({ size = 24, className }: { size?: number; className?: string }) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 1024 1024"
      role="img"
      aria-label="WireLink"
    >
      <defs>
        {/* Dark edge only in the gap, so the link stays visible on light backgrounds. */}
        <clipPath id="wl-gap">
          <rect x="470" y="0" width="84" height="1024" />
        </clipPath>
      </defs>
      <rect className="wl-tile-left" x="76" y="308" width="394" height="408" rx="88" fill="#38baf6" />
      <rect className="wl-tile-right" x="554" y="308" width="394" height="408" rx="88" fill="#3bb64e" />
      <line x1="234" y1="512" x2="790" y2="512" stroke="#0d1017" strokeWidth="112" clipPath="url(#wl-gap)" />
      <g fill="none" stroke="#ffffff" strokeWidth="78" strokeLinecap="round" strokeLinejoin="round">
        <line x1="234" y1="512" x2="790" y2="512" />
        <polyline points="324,420 228,512 324,604" />
        <polyline points="700,420 796,512 700,604" />
      </g>
    </svg>
  );
}

/**
 * Loading indicator built from the logo: the blue tile glows, then the green one, while a thin
 * line fills underneath (a 3 second loop). `compact` is the small inline version.
 */
export function Loader({
  label,
  hint,
  compact = false,
}: {
  label?: string;
  hint?: string;
  compact?: boolean;
}) {
  return (
    <div className={`wl-loader ${compact ? "compact" : ""}`} role="status" aria-live="polite">
      <div className="wl-loader-art">
        <LogoMark size={compact ? 34 : 96} />
        <div className="wl-loader-track">
          <div className="wl-loader-fill" />
        </div>
      </div>
      {(label || hint) && (
        <div className="wl-loader-text">
          {label && <div className="wl-loader-label">{label}</div>}
          {hint && <div className="wl-loader-hint">{hint}</div>}
        </div>
      )}
    </div>
  );
}
