import { ArrowDownToLine, House, Minus, Plus, Rss, Settings2, Square, X } from "lucide-react";
import { windowAction } from "../lib/api";
import { speed } from "../lib/format";
import { useStore } from "../store";
import { useLatest } from "./Animated";
import { ProgressNumber } from "./ProgressNumber";

export function TitleBar() {
  const total = useStore((s) => s.tasks.reduce((a, t) => a + (t.status === "active" ? t.speed : 0), 0));
  return (
    <div className="titlebar" data-tauri-drag-region>
      <div className="tb-speed" data-tauri-drag-region>
        {total > 0 && (
          <span className="tb-speed-val">
            <ArrowDownToLine size={13} /> <ProgressNumber value={total} format={speed} />
          </span>
        )}
      </div>
      <div className="win-ctrls">
        <button onClick={() => windowAction("minimize")} aria-label="最小化">
          <Minus size={15} />
        </button>
        <button onClick={() => windowAction("maximize")} aria-label="最大化">
          <Square size={12} />
        </button>
        <button className="close" onClick={() => windowAction("close")} aria-label="关闭">
          <X size={16} />
        </button>
      </div>
    </div>
  );
}

export function Sidebar() {
  const view = useStore((s) => s.view);
  const setView = useStore((s) => s.setView);
  const openAdd = useStore((s) => s.openAdd);

  return (
    <nav className="sidebar" aria-label="主导航">
      <div className="logo" data-tauri-drag-region>
        <img src="/app-icon.svg" alt="" /><strong data-tauri-drag-region>NDM</strong>
      </div>
      {/* MD3 导航栏顶部的 FAB，默认主题下隐藏 */}
      <button className="rail-fab" onClick={() => openAdd()} aria-label="新建任务" title="新建任务 (Ctrl+N)">
        <Plus size={24} />
      </button>
      <div className="nav">
        <button className={`nav-btn ${view === "home" ? "active" : ""}`} onClick={() => setView("home")} aria-current={view === "home" ? "page" : undefined}>
          <House size={18} /><span>首页</span>
        </button>
        <button className={`nav-btn ${view === "tasks" || view === "bt-detail" ? "active" : ""}`} onClick={() => setView("tasks")} aria-current={view === "tasks" || view === "bt-detail" ? "page" : undefined}>
          <ArrowDownToLine size={18} /><span>下载</span>
        </button>
        <button className={`nav-btn ${view === "rss" ? "active" : ""}`} onClick={() => setView("rss")} aria-current={view === "rss" ? "page" : undefined}>
          <Rss size={18} /><span>订阅</span>
        </button>
      </div>
      <div className="nav-footer">
        <button className={`nav-btn ${view === "settings" || view === "bt-settings" || view === "schedule" ? "active" : ""}`} onClick={() => setView("settings")} aria-current={view === "settings" || view === "bt-settings" || view === "schedule" ? "page" : undefined}>
          <Settings2 size={18} /><span>设置</span>
        </button>
      </div>
    </nav>
  );
}

export function Toast() {
  const toast = useStore((s) => s.toast);
  // 淡出过程中保留文字
  const text = useLatest(toast, !!toast);
  return <div className={`toast glass-strong ${toast ? "show" : ""}`} role="status">{text}</div>;
}
