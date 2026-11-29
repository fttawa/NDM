/** Start only for an actual download, never for status checks or alarms. */
export function createConnection({ ping, launch, enabled, wait = ms => new Promise(resolve => setTimeout(resolve, ms)), now = Date.now, timeout = 10000 }) {
  let pending = null;
  let retryAfter = 0;
  async function wake() {
    const deadline = now() + timeout;
    let timer;
    try {
      const result = await Promise.race([
        launch(),
        new Promise(resolve => { timer = setTimeout(() => resolve(null), Math.min(3000, timeout)); }),
      ]);
      if (!result?.ok) return null;
      while (now() < deadline) {
        const alive = await ping(Math.min(500, Math.max(1, deadline - now())));
        if (alive?.token) return alive;
        await wait(Math.min(250, Math.max(0, deadline - now())));
      }
      return null;
    } catch {
      return null;
    } finally {
      clearTimeout(timer);
    }
  }
  return async function ensureConnection() {
    const alive = await ping();
    if (alive?.token) return alive;
    if (!(await enabled())) return null;
    if (!pending) {
      if (now() < retryAfter) return null;
      pending = wake().then(result => {
        if (!result) retryAfter = now() + 15000;
        return result;
      }).finally(() => { pending = null; });
    }
    return pending;
  };
}
