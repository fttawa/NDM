import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { api } from "../lib/api";
import { DEFAULT_PROGRESS_REFRESH_MS, progressRefreshMs, sampleProgress } from "../lib/progress";

const RefreshContext = createContext(DEFAULT_PROGRESS_REFRESH_MS);

/** Each application window follows the saved preference and live settings changes. */
export function ProgressRefreshProvider({ children }: { children: ReactNode }) {
  const [interval, setIntervalMs] = useState(DEFAULT_PROGRESS_REFRESH_MS);
  useEffect(() => {
    let disposed = false;
    let changed = false;
    const off = api.onSettings((settings) => {
      changed = true;
      if (!disposed) setIntervalMs(progressRefreshMs(settings.progressRefreshMs));
    });
    void off.then(() => api.getSettings()).then((settings) => {
      if (!disposed && !changed) setIntervalMs(progressRefreshMs(settings.progressRefreshMs));
    }).catch(() => {});
    return () => {
      disposed = true;
      void off.then((unlisten) => unlisten()).catch(() => {});
    };
  }, []);
  return <RefreshContext.Provider value={interval}>{children}</RefreshContext.Provider>;
}

/** Numeric progress uses the chosen interval. Paused and finished values update immediately. */
export function ProgressNumber({
  value,
  format,
  className,
  live = true,
}: {
  value: number;
  format: (value: number) => string;
  className?: string;
  live?: boolean;
}) {
  const interval = useContext(RefreshContext);
  const ref = useRef<HTMLSpanElement>(null);
  const latest = useRef({ value, format });
  useLayoutEffect(() => {
    latest.current = { value, format };
    if (!live && ref.current) ref.current.textContent = format(value);
  });
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    const read = () => latest.current.format(latest.current.value);
    if (!live) {
      element.textContent = read();
      return;
    }
    return sampleProgress(read, (text) => { element.textContent = text; }, interval);
  }, [interval, live]);
  return <span ref={ref} className={className} />;
}
