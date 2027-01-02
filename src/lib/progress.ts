export const DEFAULT_PROGRESS_REFRESH_MS = 500;
export const PROGRESS_REFRESH_INTERVALS = [500, 1000, 2000] as const;

export function progressRefreshMs(value: unknown): number {
  return PROGRESS_REFRESH_INTERVALS.some((interval) => interval === value)
    ? value as number
    : DEFAULT_PROGRESS_REFRESH_MS;
}

type Clock = Pick<typeof globalThis, "setInterval" | "clearInterval">;

/** Read the latest value on a fixed timer and avoid writing unchanged text. */
export function sampleProgress(
  read: () => string,
  write: (text: string) => void,
  interval: number,
  clock: Clock = globalThis,
) {
  let previous: string | undefined;
  const update = () => {
    const text = read();
    if (text !== previous) {
      write(text);
      previous = text;
    }
  };
  update();
  const timer = clock.setInterval(update, progressRefreshMs(interval));
  return () => clock.clearInterval(timer);
}
