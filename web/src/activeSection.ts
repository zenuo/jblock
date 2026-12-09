import { useEffect, useState } from "react";
import { parseSectionId, sectionDomId, type ReportSection, type ReportSectionId } from "./reportNav";

/** Highlight the nav entry of the section most in view (same behavior as the thread report). */
export function useActiveSection(sections: ReportSection[], dep: unknown): [ReportSectionId | null, (id: ReportSectionId) => void] {
  const [active, setActive] = useState<ReportSectionId | null>(sections[0]?.id ?? null);
  useEffect(() => {
    const els = sections
      .map((s) => document.getElementById(sectionDomId(s.id)))
      .filter((el): el is HTMLElement => el !== null);
    if (els.length === 0) return;
    const ratios = new Map<string, number>();
    const obs = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) ratios.set(entry.target.id, entry.isIntersecting ? entry.intersectionRatio : 0);
        let bestId: string | null = null;
        let best = 0;
        for (const [id, ratio] of ratios) {
          if (ratio > best) {
            best = ratio;
            bestId = id;
          }
        }
        const parsed = bestId ? parseSectionId(bestId) : null;
        if (parsed) setActive(parsed);
      },
      { rootMargin: "-12% 0px -55% 0px", threshold: [0, 0.15, 0.35, 0.6, 1] },
    );
    for (const el of els) obs.observe(el);
    return () => obs.disconnect();
  }, [sections, dep]);
  return [active, setActive];
}
