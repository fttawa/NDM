import { useEffect, useState } from "react";
import { Download, FolderOpen, Pencil, Plus, RefreshCw, RotateCcw, Rss, Trash2, X } from "lucide-react";
import { api, pickDirectory, type RssFeed, type RssItem } from "../lib/api";
import { ago, bytes, dateTime } from "../lib/format";
import { deleteSubscription, pendingSelection, remainingSelection, visibleRssItems, visibleSelection } from "../lib/rss";
import { useStore } from "../store";
import { Modal } from "./Modals";
import { Segmented, Switch } from "./ui";

const blank: RssFeed = { id: "", name: "", url: "", saveDir: "", subfolder: false, enabled: true, autoDownload: false, include: "", exclude: "", regex: false, interval: 30, lastChecked: null, lastError: null };

export function RssView() {
  const [onlyMatched, setOnlyMatched] = useState(() => {
    try { return localStorage.getItem("ndm.rssOnlyMatched") === "1"; }
    catch { return false; }
  });
  const [feeds, setFeeds] = useState<RssFeed[]>([]);
  const [current, setCurrent] = useState<string | null>(null);
  const [editing, setEditing] = useState<RssFeed | null>(null);
  const [now, setNow] = useState(Date.now());

  useEffect(() => {
    try { localStorage.setItem("ndm.rssOnlyMatched", onlyMatched ? "1" : "0"); }
    catch { /* 本地存储不可用时仍可在当前页面筛选 */ }
  }, [onlyMatched]);
  useEffect(() => {
    api.rssFeeds().then(setFeeds).catch(() => {});
    const off = api.onRss(setFeeds);
    const timer = setInterval(() => setNow(Date.now()), 30000);
    return () => { void off.then((f) => f()); clearInterval(timer); };
  }, []);
  const feed = feeds.find((f) => f.id === current) ?? feeds[0];

  return <div className="view">
    <header className="view-head">
      <div><h1>订阅 <span className="page-count">{feeds.length}</span></h1><p className="muted">定时检查 RSS / Atom 订阅，按规则自动下载新条目</p></div>
      <div className="toolbar-actions"><button className="btn primary" onClick={() => setEditing({ ...blank })}><Plus size={17} /> 添加订阅</button></div>
    </header>
    {!feeds.length ? <section className="tile glass rss-empty"><Rss size={28} /><p>还没有订阅。添加订阅地址后，可以浏览条目手动下载，或设置规则自动下载新条目。</p></section> :
    <div className="rss-layout">
      <nav className="tile glass rss-feeds" aria-label="订阅列表">
        {feeds.map((f) => <button key={f.id} className={`rss-feed ${f.id === feed.id ? "active" : ""}`} onClick={() => setCurrent(f.id)}>
          <span className="ellipsis">{f.name || f.url}</span>
          <span className={`small ${f.lastError ? "err" : "muted"}`}>{f.lastError ? "刷新失败" : !f.enabled ? "已停用" : f.autoDownload ? "自动下载" : "仅浏览"}</span>
        </button>)}
      </nav>
      <FeedItems key={`${feed.id}|${feed.url}`} feed={feed} now={now} edit={() => setEditing({ ...feed })} onlyMatched={onlyMatched} setOnlyMatched={setOnlyMatched} />
    </div>}
    <FeedEditor feed={editing} onClose={() => setEditing(null)} onSaved={(f) => { setEditing(null); setCurrent(f.id); }} />
  </div>;
}

// 每个订阅有自己的加载与勾选状态。切换订阅时，旧请求的结果不会覆盖新列表。
function FeedItems({ feed, now, edit, onlyMatched, setOnlyMatched }: { feed: RssFeed; now: number; edit: () => void; onlyMatched: boolean; setOnlyMatched: (value: boolean) => void }) {
  const toast = useStore((s) => s.showToast);
  const [items, setItems] = useState<RssItem[] | null>(null);
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const [failures, setFailures] = useState(new Map<string, string>());
  const [action, setAction] = useState<"refresh" | "download" | "delete" | null>(null);
  const busy = action !== null;
  const [error, setError] = useState("");
  const update = (next: RssItem[]) => {
    setItems(next);
    setChecked((old) => new Set(next.filter((i) => i.link && old.has(i.key)).map((i) => i.key)));
    setError("");
  };
  useEffect(() => {
    api.rssItems(feed.id).then(update).catch((e) => { setError(String(e)); setItems([]); });
  }, [feed.id]);
  useEffect(() => {
    // 后台事件只同步缓存，避免网络错误触发重复请求。
    if (busy || items === null) return;
    let cancelled = false;
    api.rssCached(feed.id).then((next) => {
      if (!cancelled && next) update(next);
    }).catch((e) => {
      if (!cancelled) setError(String(e));
    });
    return () => { cancelled = true; };
  }, [feed.id, feed.lastChecked, feed.include, feed.exclude, feed.regex]);

  const refresh = async () => {
    setAction("refresh");
    try { update(await api.rssRefresh(feed.id)); setFailures(new Map()); }
    catch (e) { setError(String(e)); }
    finally { setAction(null); }
  };
  const download = async (keys: string[]) => {
    if (busy || !keys.length) return;
    setAction("download");
    try {
      const { added, failures } = await api.rssDownload(feed.id, keys);
      const failed = new Map(failures);
      setFailures((old) => {
        const next = new Map(old);
        for (const key of keys) next.delete(key);
        for (const [key, message] of failed) next.set(key, message);
        return next;
      });
      setChecked((old) => remainingSelection(old, keys, failed));
      if (failures.length) toast(keys.length === 1 ? failures[0][1] : `已提交 ${added} 个下载任务，${failures.length} 个失败`);
      else toast(`已提交 ${added} 个下载任务`);
      update(await api.rssItems(feed.id));
    } catch (e) { toast(String(e)); }
    finally { setAction(null); }
  };
  const remove = async () => {
    if (busy) return;
    setAction("delete");
    try { await deleteSubscription(feed, api.rssDelete); }
    catch (e) { toast(String(e)); }
    finally { setAction(null); }
  };
  const visible = visibleRssItems(items ?? [], onlyMatched);
  const selected = visibleSelection(visible, checked);
  const pending = pendingSelection(visible, selected);
  useEffect(() => {
    setChecked((old) => visibleSelection(visibleRssItems(items ?? [], onlyMatched), old));
  }, [items, onlyMatched]);

  return <section className="tile glass rss-items">
        <div className="rss-head">
          <div className="rss-title"><b className="ellipsis">{feed.name || feed.url}</b><span className="muted small ellipsis">{feed.lastChecked ? `${ago(feed.lastChecked, now)}刷新` : "尚未刷新"} · 每 {feed.interval} 分钟 · 保存到 {feed.saveDir || "默认目录"}{feed.subfolder ? ` / ${feed.name || "订阅名称"}` : ""}</span></div>
          <div className="toolbar-actions">
            <button className="btn glass" disabled={busy || items === null} onClick={() => void refresh()}><RefreshCw size={15} className={action === "refresh" ? "spin" : ""} /> 刷新</button>
            <button className="icon-btn ghost" title="编辑" aria-label="编辑订阅" disabled={busy} onClick={edit}><Pencil size={16} /></button>
            <button className="icon-btn ghost" title="删除" aria-label="删除订阅" disabled={busy} onClick={() => void remove()}><Trash2 size={16} /></button>
          </div>
        </div>
        {(error || feed.lastError) && <p className="err small" role="alert">{error || feed.lastError}</p>}
        <div className="rss-filter">
          <Segmented value={onlyMatched ? "matched" : "all"} onChange={(value) => setOnlyMatched(value === "matched")}
            options={[{ value: "all", label: "全部" }, { value: "matched", label: "仅看匹配" }]} />
          {items && <span className="muted small">显示 {visible.length} / {items.length} 个条目</span>}
        </div>
        {items === null ? <p className="muted small">加载中…</p> : !items.length ? <p className="muted small">没有条目</p> : <>
          <div className="rss-bar">
            <label className="check-row"><input type="checkbox" disabled={busy || pending.disabled} checked={pending.allChecked} onChange={() => setChecked(pending.toggle())} /><span>全选未添加</span></label>
            <span className="muted small">{items.length} 个条目 · {items.filter((i) => i.matched).length} 个符合规则</span>
            <button className="btn primary" disabled={busy || !selected.size} onClick={() => void download([...selected])}><Download size={15} /> 下载选中{selected.size ? `（${selected.size}）` : ""}</button>
          </div>
          {!visible.length && <p className="muted small">没有符合当前过滤规则的条目，可切换到「全部」查看。</p>}
          <ul className="rss-list">{visible.map((i) => <li key={i.key} className={i.downloaded ? "done" : ""}>
            <input type="checkbox" aria-label={i.title} disabled={busy || !i.link} checked={selected.has(i.key)} onChange={() => { const next = new Set(selected); if (next.has(i.key)) next.delete(i.key); else next.add(i.key); setChecked(next); }} />
            <div className="rss-item-main">
              {i.page ? <a className="ellipsis" href={i.page} onClick={(e) => { e.preventDefault(); void api.openUrl(i.page!); }}>{i.title}</a> : <span className="ellipsis">{i.title}</span>}
              <span className="muted small">{[i.published && dateTime(i.published), i.size && bytes(i.size), !i.link ? "无下载链接" : i.torrent ? "BT" : "文件", i.downloaded && "已添加"].filter(Boolean).join(" · ")}</span>
              {failures.has(i.key) && <span className="err small" role="alert">{failures.get(i.key)}</span>}
            </div>
            {i.downloaded && i.link ? <button className="btn glass rss-retry" aria-label={`重新下载 ${i.title}`} disabled={busy} onClick={() => void download([i.key])}><RotateCcw size={14} /> 重新下载</button> : i.matched && feed.autoDownload && feed.enabled ? <span className="rss-tag accent">符合规则</span> : null}
          </li>)}</ul>
        </>}
  </section>;
}

function FeedEditor({ feed, onClose, onSaved }: { feed: RssFeed | null; onClose: () => void; onSaved: (f: RssFeed) => void }) {
  const [draft, setDraft] = useState<RssFeed>(blank);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => { if (feed) { setDraft(feed); setError(""); } }, [feed]);
  const set = (patch: Partial<RssFeed>) => { setDraft((d) => ({ ...d, ...patch })); setError(""); };
  return <Modal open={!!feed} onClose={() => !busy && onClose()} width={540}>
    <form className="rss-form" onSubmit={async (e) => {
      e.preventDefault(); setBusy(true);
      try { onSaved(await api.rssSave({ ...draft, interval: Number(draft.interval) || 30 })); } catch (err) { setError(String(err)); } finally { setBusy(false); }
    }}>
      <div className="modal-head"><div className="modal-icon"><Rss size={18} /></div><div><h2>{draft.id ? "编辑订阅" : "添加订阅"}</h2><p className="muted">支持 RSS 与 Atom，条目可为磁力链接、种子或文件</p></div><button type="button" className="icon-btn ghost" disabled={busy} onClick={onClose} aria-label="关闭"><X size={18} /></button></div>
      <label className="field"><span>订阅地址</span><input className="input mono" type="url" required autoFocus value={draft.url} placeholder="https://…" onChange={(e) => set({ url: e.target.value })} /></label>
      <div className="field-grid">
        <label className="field"><span>名称</span><input className="input" value={draft.name} placeholder="留空使用订阅标题" onChange={(e) => set({ name: e.target.value })} /></label>
        <label className="field"><span>刷新间隔（分钟）</span><input className="input" type="number" min={5} max={1440} value={draft.interval} onChange={(e) => set({ interval: Number(e.target.value) })} /></label>
      </div>
      <label className="field"><span>保存目录</span><div className="rss-dir"><input className="input" value={draft.saveDir} placeholder="留空使用默认下载目录" onChange={(e) => set({ saveDir: e.target.value })} /><button type="button" className="btn glass" onClick={async () => { const d = await pickDirectory(draft.saveDir || undefined); if (d) set({ saveDir: d }); }}><FolderOpen size={15} /></button></div></label>
      <label className="check-row"><Switch label="按订阅名称自动创建子文件夹" checked={draft.subfolder} onChange={(value) => set({ subfolder: value })} /><span>按订阅名称自动创建子文件夹</span></label>
      {draft.subfolder && <p className="muted small">新任务保存到「{draft.saveDir || "默认下载目录"} / {draft.name || "订阅标题"}」。修改名称或保存目录后，已有任务仍使用原位置。</p>}
      <label className="check-row"><Switch label="启用定时刷新" checked={draft.enabled} onChange={(v) => set({ enabled: v })} /><span>启用定时刷新</span></label>
      <label className="check-row"><Switch label="自动下载符合规则的新条目" checked={draft.autoDownload} onChange={(v) => set({ autoDownload: v })} /><span>自动下载符合规则的新条目</span></label>
      <div className="field-grid">
        <label className="field"><span>包含</span><input className="input mono" value={draft.include} placeholder={draft.regex ? "正则，如 S\\d+E\\d+.*1080p" : "关键词，空格分隔，需全部出现"} onChange={(e) => set({ include: e.target.value })} /></label>
        <label className="field"><span>排除</span><input className="input mono" value={draft.exclude} placeholder={draft.regex ? "正则" : "出现任意一个即排除"} onChange={(e) => set({ exclude: e.target.value })} /></label>
      </div>
      <label className="check-row"><Switch label="使用正则表达式" checked={draft.regex} onChange={(v) => set({ regex: v })} /><span>使用正则表达式（不区分大小写）</span></label>
      <p className="muted small">包含留空表示全部条目。只自动下载新出现的条目。移走文件或删除任务后不会自动重复下载，仍可在列表中手动重下。</p>
      {feed?.id && draft.url.trim() !== feed.url && <p className="err small">更换地址会清除原订阅的去重记录，已有任务和文件会保留。</p>}
      {error && <p className="err" role="alert">{error}</p>}
      <div className="modal-foot"><button type="button" className="btn glass" disabled={busy} onClick={onClose}>取消</button><button type="submit" className="btn primary" disabled={busy || !draft.url.trim()}>{busy ? "保存中…" : "保存"}</button></div>
    </form>
  </Modal>;
}
