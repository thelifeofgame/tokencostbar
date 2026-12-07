import { useEffect, useState, type ReactNode } from "react";

export function Group({ title, footnote, children }: { title?: string; footnote?: ReactNode; children: ReactNode }) {
  return (
    <section className="space-y-1.5">
      {title && <h3 className="px-1 text-[12px] font-semibold text-label">{title}</h3>}
      <div className="divide-y divide-sep rounded-xl bg-fill">{children}</div>
      {footnote && <p className="px-1 text-[11px] leading-snug text-label-3">{footnote}</p>}
    </section>
  );
}

export function Row({ label, hint, children }: { label: ReactNode; hint?: ReactNode; children?: ReactNode }) {
  return (
    <div className="flex min-h-10 items-center justify-between gap-4 px-3 py-2 text-[12.5px]">
      <div className="min-w-0">
        <div className="text-label">{label}</div>
        {hint && <div className="mt-0.5 text-[11px] leading-snug text-label-3">{hint}</div>}
      </div>
      <div className="flex shrink-0 items-center gap-2 text-label-2">{children}</div>
    </div>
  );
}

export function Toggle({ checked, onChange, label }: { checked: boolean; onChange: (v: boolean) => void; label: string }) {
  return (
    <button
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className={`relative h-[22px] w-[38px] shrink-0 rounded-full transition-colors duration-200 ${checked ? "bg-accent" : "bg-fill-2"}`}
    >
      <span
        className="absolute left-[2px] top-[2px] size-[18px] rounded-full bg-white shadow transition-transform duration-200 [transition-timing-function:var(--ease-spring)]"
        style={{ transform: checked ? "translateX(16px)" : "none" }}
      />
    </button>
  );
}

export function Select<V extends string>({
  value,
  options,
  onChange,
  label,
}: {
  value: V;
  options: Array<{ value: V; label: string }>;
  onChange: (v: V) => void;
  label: string;
}) {
  return (
    <select
      aria-label={label}
      value={value}
      onChange={(e) => onChange(e.target.value as V)}
      className="h-7 max-w-56 rounded-lg border border-sep bg-transparent px-2 text-[12px] text-label outline-none focus:border-accent"
    >
      {options.map((o) => (
        <option key={o.value} value={o.value}>
          {o.label}
        </option>
      ))}
    </select>
  );
}

/** Text field that commits on Enter or blur, so typing doesn't save every keystroke. */
export function TextField({
  value,
  onCommit,
  placeholder,
  label,
  type = "text",
  width = "w-48",
  mono = false,
}: {
  value: string;
  onCommit: (v: string) => void;
  placeholder?: string;
  label: string;
  type?: "text" | "password" | "number" | "time";
  width?: string;
  mono?: boolean;
}) {
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);
  const commit = () => {
    if (draft !== value) onCommit(draft);
  };
  return (
    <input
      aria-label={label}
      type={type}
      value={draft}
      placeholder={placeholder}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === "Enter" && commit()}
      className={`h-7 ${width} rounded-lg border border-sep bg-transparent px-2 text-[12px] text-label outline-none placeholder:text-label-3 focus:border-accent ${mono ? "font-mono" : ""}`}
    />
  );
}

export function Button({
  children,
  onClick,
  disabled,
  tone = "normal",
  title,
  type = "button",
}: {
  children: ReactNode;
  onClick?: () => void;
  disabled?: boolean;
  tone?: "normal" | "primary" | "danger" | "quiet";
  title?: string;
  type?: "button" | "submit";
}) {
  const tones = {
    normal: "bg-fill-2 text-label hover:bg-[color-mix(in_srgb,var(--label)_14%,transparent)]",
    primary: "bg-accent text-white hover:opacity-90",
    danger: "bg-fill-2 text-crit hover:bg-[color-mix(in_srgb,var(--crit)_14%,transparent)]",
    quiet: "text-label-2 hover:bg-fill-2 hover:text-label",
  };
  return (
    <button
      type={type}
      onClick={onClick}
      disabled={disabled}
      title={title}
      className={`tb-press inline-flex h-7 items-center gap-1.5 rounded-lg px-3 text-[12px] font-medium disabled:opacity-40 ${tones[tone]}`}
    >
      {children}
    </button>
  );
}

/** "20, 5" ⇄ [20, 5] */
export function parseList(s: string): number[] {
  return s
    .split(/[,\s，]+/)
    .map((x) => Number(x))
    .filter((n) => Number.isFinite(n) && n >= 1 && n <= 99);
}
