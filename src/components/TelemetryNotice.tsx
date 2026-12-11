import { useEffect, useState } from "react";
import { Users } from "lucide-react";
import { api } from "../lib/api";
import { useStore } from "../store";
import { usePresence } from "./Animated";

/** 首次使用或更新后询问一次是否参与用户数统计；不理会视为不同意 */
export function TelemetryNotice() {
  const [show, setShow] = useState(false);
  const [busy, setBusy] = useState(false);
  const showToast = useStore((s) => s.showToast);
  const { mounted, closing } = usePresence(show, 220);

  useEffect(() => {
    let disposed = false;
    let asking = false;
    const ask = async () => {
      // 静默启动时窗口未显示，等用户真正打开主窗口再问
      if (asking || !document.hasFocus()) return;
      asking = true;
      window.removeEventListener("focus", ask);
      try {
        const status = await api.telemetryStatus();
        if (disposed || !status.available || status.asked) return;
        await api.telemetryAsked();
        if (!disposed) setShow(true);
      } catch {
        /* 统计不可用时不打扰用户 */
      }
    };
    window.addEventListener("focus", ask);
    void ask();
    return () => {
      disposed = true;
      window.removeEventListener("focus", ask);
    };
  }, []);

  const choose = async (enabled: boolean) => {
    setBusy(true);
    try {
      await api.setTelemetry(enabled);
      setShow(false);
      if (enabled) showToast("感谢支持，可随时在设置中关闭");
    } catch (error) {
      showToast(String(error));
    } finally {
      setBusy(false);
    }
  };

  if (!mounted) return null;
  return (
    <div className={`update-notice telemetry-notice glass ${closing ? "closing" : ""}`} role="region" aria-label="用户数统计">
      <Users size={16} />
      <div>
        <b>帮助统计 NDM 用户数？</b>
        <p className="muted small">每天最多发送一次本机标识的加盐哈希，仅用于统计人数，不含下载内容。可随时在设置中关闭。</p>
        <div className="notice-actions">
          <button className="btn glass" disabled={busy} onClick={() => choose(false)}>不用了</button>
          <button className="btn glass" disabled={busy} onClick={() => choose(true)}>同意</button>
        </div>
      </div>
    </div>
  );
}
