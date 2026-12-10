import { useCallback, useEffect, useId, useRef, useState } from "react";
import { useI18n, type MessageKey } from "./i18n";

export type SampleKind = "thread" | "gc" | "heap";

const SAMPLES: ReadonlyArray<{ kind: SampleKind; label: MessageKey; hint: MessageKey; testId: string }> = [
  { kind: "thread", label: "app.sampleThread", hint: "app.sampleThreadHint", testId: "load-thread-sample" },
  { kind: "gc", label: "app.sampleGc", hint: "app.sampleGcHint", testId: "load-gc-sample" },
  { kind: "heap", label: "app.sampleHeap", hint: "app.sampleHeapHint", testId: "load-heap-sample" },
];

/** One "Load sample" button with a menu of the thread dump, GC log and heap dump samples. */
export default function SampleMenu({ disabled, onPick }: { disabled: boolean; onPick: (kind: SampleKind) => void }) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const menuId = useId();

  const close = useCallback(() => setOpen(false), []);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) close();
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") close();
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, close]);

  return (
    <div className="sample-menu" ref={rootRef}>
      <button
        type="button"
        className="btn sample-menu-trigger"
        data-testid="load-sample"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={menuId}
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
      >
        {t("app.loadSample")}
        <svg className="sample-menu-caret" viewBox="0 0 12 12" aria-hidden="true" focusable="false">
          <path d="M3 4.5 6 7.5 9 4.5" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      </button>
      {open && (
        <ul id={menuId} className="sample-menu-list" role="menu" aria-label={t("app.loadSample")}>
          {SAMPLES.map((s) => (
            <li key={s.kind} role="presentation">
              <button
                type="button"
                role="menuitem"
                className="sample-menu-option"
                data-testid={s.testId}
                onClick={() => {
                  close();
                  onPick(s.kind);
                }}
              >
                <span className="sample-menu-label">{t(s.label)}</span>
                <span className="sample-menu-hint">{t(s.hint)}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
