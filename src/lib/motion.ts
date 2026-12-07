import { useEffect, useRef, useState } from "react";

const reducedMotion = () => window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;

const easeOutCubic = (t: number) => 1 - (1 - t) ** 3;

/**
 * Tweens a displayed number toward `target`. Bumping `replayKey` restarts the
 * tween from zero (used when the popover opens).
 */
export function useTween(target: number, replayKey: number, duration = 700): number {
  const [value, setValue] = useState(target);
  const shown = useRef(target);
  const lastReplay = useRef(replayKey);

  useEffect(() => {
    const from = lastReplay.current !== replayKey ? 0 : shown.current;
    lastReplay.current = replayKey;
    if (reducedMotion() || from === target) {
      shown.current = target;
      setValue(target);
      return;
    }
    let raf = 0;
    const start = performance.now();
    const tick = (t: number) => {
      const p = Math.min(1, (t - start) / duration);
      shown.current = from + (target - from) * easeOutCubic(p);
      setValue(shown.current);
      if (p < 1) raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [target, replayKey, duration]);

  return value;
}
