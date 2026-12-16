import { useEffect, useState } from "react";
import { Copy, Eye, EyeOff, RefreshCw } from "lucide-react";
import { api, isTauri, type Aria2Status, writeClipboard } from "../lib/api";
import { useStore } from "../store";
import { IconButton, Switch } from "./ui";

export function Aria2Settings() {
  const toast = useStore(s => s.showToast);
  const [saved, setSaved] = useState<Aria2Status | null>(null);
  const [port, setPort] = useState("");
  const [secret, setSecret] = useState("");
  const [visible, setVisible] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const load = (next: Aria2Status) => {
    setSaved(next);
    setPort(String(next.config.port));
    setSecret(next.config.secret);
    setError(next.error ?? "");
    setVisible(false);
  };
  useEffect(() => {
    api.aria2Settings().then(load).catch(e => setError(String(e)));
  }, []);

  if (!saved) return <p className={error ? "err small" : "muted small"}>{error || "正在读取 RPC 配置…"}</p>;
  const config = saved.config;
  const dirty = String(config.port) !== port || config.secret !== secret;
  const endpoint = `http://127.0.0.1:${config.port}/jsonrpc`;
  const apply = async (enabled: boolean) => {
    if (busy) return;
    // 即使正在编辑无效的端口或密钥，也允许立即关闭服务。
    const disable = config.enabled && !enabled;
    const next = disable ? { ...config, enabled: false } : { enabled, port: Number(port), secret };
    if (!Number.isInteger(next.port) || next.port < 1 || next.port > 65535) {
      setError("请填写 1–65535 之间的端口号");
      return;
    }
    if (!next.secret.trim() || next.secret.trim() !== next.secret) {
      setError("请填写 RPC 密钥，首尾不能有空格");
      return;
    }
    setBusy(true);
    try {
      load(await api.setAria2(next));
      toast(disable ? "Aria2 RPC 已关闭" : "RPC 配置已保存");
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  };
  const copy = async (value: string, label: string) => {
    try { await writeClipboard(value); toast(`${label}已复制`); }
    catch (e) { toast(String(e)); }
  };
  return <>
    <label className="set-row">
      <span>启用 Aria2 RPC</span>
      <Switch label="启用 Aria2 RPC" checked={config.enabled} disabled={busy} onChange={apply} />
    </label>
    <div className="set-row">
      <span className={`small ${saved.running ? "ok" : "muted"}`}>
        {isTauri ? saved.running ? "监听中" : "未监听" : "预览"} · <span className="mono rpc-endpoint">{endpoint}</span>
      </span>
      <IconButton title="复制 RPC 地址" disabled={busy || dirty} onClick={() => void copy(endpoint, "RPC 地址")}><Copy size={15} /></IconButton>
    </div>
    <form className="rpc-form" onSubmit={e => { e.preventDefault(); void apply(config.enabled); }}>
      <div className="rpc-fields">
        <label className="field"><span>端口</span>
          <input className="input mono" inputMode="numeric" maxLength={5} disabled={busy} value={port}
            onChange={e => { setPort(e.target.value.replace(/\D/g, "")); setError(""); }} />
        </label>
        <div className="field">
          <label htmlFor="rpc-secret">RPC 密钥</label>
          <div className="rpc-key">
            <input id="rpc-secret" className="input mono" type={visible ? "text" : "password"}
              autoComplete="new-password" spellCheck={false} maxLength={256} disabled={busy} value={secret}
              onChange={e => { setSecret(e.target.value); setError(""); }} />
            <IconButton title={visible ? "隐藏密钥" : "显示密钥"} disabled={busy} onClick={() => setVisible(!visible)}>
              {visible ? <EyeOff size={15} /> : <Eye size={15} />}
            </IconButton>
            <IconButton title="生成随机密钥" disabled={busy} onClick={() => {
              setSecret(crypto.randomUUID().replaceAll("-", ""));
              setError("");
            }}><RefreshCw size={15} /></IconButton>
            <IconButton title="复制 RPC 密钥" disabled={busy || !secret || dirty} onClick={() => void copy(secret, "RPC 密钥")}><Copy size={15} /></IconButton>
          </div>
        </div>
      </div>
      {error && <p className="err small" role="alert">{error}</p>}
      <div className="set-row">
        <p className="muted small">{dirty ? "修改后请应用配置，再复制地址和密钥。" : "仅限本机。持有密钥的网页可直接添加下载，请只交给可信脚本。"}</p>
        <button className="btn glass" type="submit" disabled={busy || (!dirty && !saved.error)}>
          {busy ? "应用中…" : saved.error && !dirty ? "重试" : "应用配置"}
        </button>
      </div>
    </form>
  </>;
}
