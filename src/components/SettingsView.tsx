import { Bell, Cable, Clipboard, Copy, FolderOpen, Gauge, Globe, Layers, Network, Palette, Plug, Power, RefreshCw, Users, Zap } from "lucide-react";

const GITHUB_URL = "https://github.com/fttawa/NDM";

/** GitHub 标志（Octicons mark-github；lucide 1.x 已移除品牌图标） */
function GithubMark({ size = 14 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" fill="currentColor" aria-hidden>
      <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0016 8c0-4.42-3.58-8-8-8z" />
    </svg>
  );
}
import { useEffect, useState } from "react";
import { api, pickDirectory, pickExportPath, pickImportPath, writeClipboard, type ImportPreview, type BridgeStatus, type GlassSupport, type Settings, type TelemetryStatus } from "../lib/api";
import { useStore } from "../store";
import { Segmented, Slider, Switch } from "./ui";
import { Modal } from "./Modals";
import { Aria2Settings } from "./Aria2Settings";
import { ReleaseNotes } from "./ReleaseNotes";
import { updateBusy, updateLabels, useUpdateStatus } from "./UpdateNotice";
import { bytes, dateTime } from "../lib/format";
import { ProgressNumber } from "./ProgressNumber";

const settingLabels: Record<keyof Settings, string> = {
  downloadDir: "默认下载目录", maxConcurrent: "同时下载任务数", connections: "每任务连接数",
  speedLimit: "全局限速", userAgent: "User-Agent", notify: "完成通知", clipboardWatch: "剪贴板监听", clipboardForeground: "剪贴板前台提醒",
  closeToTray: "关闭到托盘", resumeOnStart: "启动时继续下载", glass: "窗口材质", theme: "界面风格",
  browserIntegration: "浏览器集成", captureConfirm: "下载确认框", proxyMode: "代理模式", proxyUrl: "代理地址", overclock: "连接超频",
  bt: "BT 下载配置",
  autoUpdate: "自动更新", updateMirrors: "更新镜像回退",
  captureOnTop: "下载小窗置顶", taskView: "下载列表视图", downloadWindow: "允许下载时段",
  progressRefreshMs: "进度数字刷新间隔",
};

function Tile({ icon, title, desc, className = "", children }: { icon: React.ReactNode; title: string; desc?: string; className?: string; children: React.ReactNode }) {
  return (
    <div className={`tile glass set-tile ${className}`}>
      <div className="set-head">
        <div className="set-icon">{icon}</div>
        <div>
          <div className="set-title">{title}</div>
          {desc && <div className="muted small">{desc}</div>}
        </div>
      </div>
      <div className="set-body">{children}</div>
    </div>
  );
}

export function SettingsView() {
  const settings = useStore((s) => s.settings);
  const save = useStore((s) => s.saveSettings);
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [importing, setImporting] = useState(false);
  const [checking, setChecking] = useState(false);
  const [update, setUpdate] = useUpdateStatus();
  const [updateError, setUpdateError] = useState("");
  const [ua, setUa] = useState("");
  const [customUa, setCustomUa] = useState(false);
  const [limit, setLimit] = useState("0");
  const [proxyUrl, setProxyUrl] = useState("");
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; msg: string } | null>(null);
  // 选择「自定义」但尚未填写地址时，只在界面上切换，填写后再保存
  const [customPending, setCustomPending] = useState(false);
  const [bridge, setBridge] = useState<BridgeStatus | null>(null);
  const [startup, setStartup] = useState<boolean | null>(null);
  const [glassSupport, setGlassSupport] = useState<GlassSupport | null>(null);
  const [telemetry, setTelemetry] = useState<TelemetryStatus | null>(null);
  const [startupBusy, setStartupBusy] = useState(false);
  const [startupError, setStartupError] = useState("");
  const showToast = useStore((s) => s.showToast);

  useEffect(() => {
    api.telemetryStatus().then(setTelemetry).catch(() => {});
    api.glassSupport().then(setGlassSupport).catch(() => {});
    api.getStartup().then(setStartup).catch(error => setStartupError(String(error)));
  }, []);

  // 定时刷新接入状态（端口被占用时后端会自动重试）
  useEffect(() => {
    const load = () => api.bridgeStatus().then(setBridge).catch(() => setBridge(null));
    load();
    const timer = setInterval(load, 2000);
    return () => clearInterval(timer);
  }, [settings?.browserIntegration]);

  const openExtensionDir = async (copy: boolean) => {
    try {
      const dir = await api.extensionDir();
      if (copy) {
        await writeClipboard(dir);
        showToast("扩展目录路径已复制");
      } else {
        await api.openDir(dir);
      }
    } catch (e) {
      showToast(String(e));
    }
  };

  useEffect(() => {
    if (settings) {
      setUa(settings.userAgent || navigator.userAgent);
      setLimit(String(settings.speedLimit));
      setProxyUrl(settings.proxyUrl);
    }
  }, [settings]);

  if (!settings) return null;
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => save({ [k]: v } as Partial<Settings>);

  return (
    <div>
      <section className="bento settings-bento">
        <Tile icon={<FolderOpen size={18} />} title="默认下载目录" desc="新任务默认保存的位置" className="span-2">
          <div className="input-group">
            <input className="input" value={settings.downloadDir} onChange={(e) => set("downloadDir", e.target.value)} />
            <button
              className="btn glass"
              onClick={async () => {
                const d = await pickDirectory(settings.downloadDir);
                if (d) set("downloadDir", d);
              }}
            >
              浏览
            </button>
          </div>
        </Tile>

        <Tile icon={<Palette size={18} />} title="外观" desc="界面风格与窗口材质" className="span-2 row-2">
          <div className="set-row">
            <span>界面风格</span>
            <Segmented
              value={settings.theme === "md3" ? "md3" : "default"}
              onChange={(v) => set("theme", v)}
              options={[
                { value: "default", label: "默认" },
                { value: "md3", label: "Material 3" },
              ]}
            />
          </div>
          <div className="set-row">
            <span>进度数字刷新</span>
            <Segmented
              value={String(settings.progressRefreshMs ?? 500)}
              onChange={(value) => set("progressRefreshMs", Number(value))}
              options={[
                { value: "500", label: "0.5 秒" },
                { value: "1000", label: "1 秒" },
                { value: "2000", label: "2 秒" },
              ]}
            />
          </div>
          <p className="muted small">控制速度、已下载大小和百分比数字的刷新间隔，主窗口与下载小窗同步生效。默认 0.5 秒，进度条仍保持平滑。</p>
          <div className="set-row">
            <span>窗口材质</span>
            <Segmented
              value={settings.glass}
              onChange={(v) => set("glass", v)}
              options={[
                { value: "acrylic", label: "亚克力" },
                { value: "mica", label: "云母" },
                { value: "none", label: "关闭" },
              ]}
            />
          </div>
          <div className="glass-preview">
            <div className={`gp-card glass ${settings.glass}`}>
              <div className="gp-line" />
              <div className="gp-line short" />
            </div>
          </div>
          <p className="muted small">亚克力会透出并模糊桌面（需 Windows 11 22H2 及以上）；云母更淡雅且省电（需 Windows 11）。</p>
          {glassSupport && settings.glass !== "none" && !glassSupport[settings.glass] && <p className="small warn">当前系统不支持该材质，已自动改用不透明背景。</p>}
        </Tile>

        <Tile icon={<Layers size={18} />} title="同时下载任务数" desc="超出的任务将排队">
          <div className="big-value">{settings.maxConcurrent}</div>
          <Slider value={settings.maxConcurrent} min={1} max={16} onChange={(v) => set("maxConcurrent", v)} />
        </Tile>

        <Tile icon={<Zap size={18} />} title="每任务连接数" desc="分段并发数，越大越快">
          <div className="big-value">{settings.connections}</div>
          <Slider value={settings.connections} min={1} max={32} onChange={(v) => set("connections", v)} />
          <label className="set-row" title="测量请求到服务器开始传输数据的延迟，预判即将传完或重试中的连接，提前补上新连接防止掉速">
            <span>超频（最多 +{Math.floor(settings.connections / 2)}）</span>
            <Switch checked={settings.overclock} onChange={(v) => set("overclock", v)} />
          </label>
        </Tile>

        <Tile icon={<Gauge size={18} />} title="全局限速" desc="0 表示不限速；HTTP、HLS 与 BT 按活跃任务数分配带宽" className="span-2">
          <div className="input-group">
            <input
              className="input"
              inputMode="numeric"
              value={limit}
              onChange={(e) => setLimit(e.target.value.replace(/\D/g, ""))}
              onBlur={() => set("speedLimit", Number(limit) || 0)}
              onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
            />
            <span className="input-suffix">KB/s</span>
          </div>
          <div className="chips">
            {[0, 512, 1024, 5120, 10240].map((v) => (
              <button key={v} className={`chip-btn ${settings.speedLimit === v ? "active" : ""}`} onClick={() => set("speedLimit", v)}>
                {v === 0 ? "不限" : v >= 1024 ? `${v / 1024} MB/s` : `${v} KB/s`}
              </button>
            ))}
          </div>
        </Tile>

        <Tile icon={<Network size={18} />} title="代理" desc="HTTP / HLS 下载代理；BT 代理在 BT 下载页独立配置" className="span-2">
          <div className="set-row">
            <span>模式</span>
            <Segmented
              value={customPending ? "custom" : settings.proxyMode}
              onChange={(v) => {
                setTestResult(null);
                const pending = v === "custom" && !proxyUrl.trim();
                setCustomPending(pending);
                if (!pending) set("proxyMode", v);
              }}
              options={[
                { value: "system", label: "跟随系统" },
                { value: "none", label: "不使用" },
                { value: "custom", label: "自定义" },
              ]}
            />
          </div>
          {(customPending || settings.proxyMode === "custom") && (
            <input
              className="input mono"
              placeholder="http://127.0.0.1:7890 或 socks5://127.0.0.1:1080"
              value={proxyUrl}
              onChange={(e) => setProxyUrl(e.target.value)}
              onBlur={async () => {
                if (!proxyUrl.trim()) return;
                if (customPending || proxyUrl.trim() !== settings.proxyUrl) {
                  await save({ proxyMode: "custom", proxyUrl });
                  // 保存失败（地址无效）时保持输入框可见，方便修改
                  if (useStore.getState().settings?.proxyMode === "custom") setCustomPending(false);
                }
              }}
              onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
            />
          )}
          <div className="set-row">
            <span className={`small ${testResult ? (testResult.ok ? "ok" : "err") : "muted"}`}>
              {testResult ? testResult.msg : customPending || settings.proxyMode === "custom" ? "支持 http / https / socks5，可带用户名密码" : settings.proxyMode === "system" ? "使用系统代理与环境变量，本机和局域网设备直连" : settings.proxyMode === "none" ? "所有请求直连" : ""}
            </span>
            <button
              className="btn glass"
              disabled={testing}
              onClick={async () => {
                setTesting(true);
                setTestResult(null);
                try {
                  const ms = await api.testProxy({ ...settings, proxyMode: customPending ? "custom" : settings.proxyMode, proxyUrl });
                  setTestResult({ ok: true, msg: `连接正常，耗时 ${ms} ms` });
                } catch (e) {
                  setTestResult({ ok: false, msg: String(e) });
                } finally {
                  setTesting(false);
                }
              }}
            >
              {testing ? "测试中…" : "测试连接"}
            </button>
          </div>
        </Tile>

        <Tile icon={<Plug size={18} />} title="浏览器集成" desc="由扩展拦截 Chrome / Edge 的下载" className="span-2">
          <label className="set-row">
            <span>启用浏览器扩展接入</span>
            <Switch checked={settings.browserIntegration} onChange={(v) => set("browserIntegration", v)} />
          </label>
          <label className="set-row">
            <span>拦截到下载时弹出确认框</span>
            <Switch checked={settings.captureConfirm} onChange={(v) => set("captureConfirm", v)} />
          </label>
          <label className="set-row"><span>下载小窗始终置顶</span><Switch label="下载小窗始终置顶" checked={settings.captureOnTop} onChange={v => set("captureOnTop", v)} /></label>
          <div className="set-row">
            <span className={`small ${bridge?.running ? "ok" : bridge?.error ? "warn" : "muted"}`}>
              {bridge?.running ? `正在监听 127.0.0.1:${bridge.port}` : bridge?.error ?? "已关闭"}
            </span>
            <div className="input-group">
              <button className="btn glass" onClick={() => openExtensionDir(true)} title="复制扩展目录路径">
                <Copy size={14} />
              </button>
              <button className="btn glass" onClick={() => openExtensionDir(false)}>
                <FolderOpen size={14} /> 扩展目录
              </button>
            </div>
          </div>
          <p className="muted small">
            安装：在浏览器打开 chrome://extensions（Edge 为 edge://extensions），开启「开发者模式」，点击「加载已解压的扩展程序」并选择扩展目录。
          </p>
        </Tile>

        <Tile icon={<Cable size={18} />} title="Aria2 RPC" desc="接收网页或脚本发送的下载任务" className="span-2">
          <Aria2Settings />
        </Tile>

        <Tile icon={<Power size={18} />} title="行为" desc="启动、托盘、通知与剪贴板" className="span-2">
          <div className="toggle-list">
            <div className="toggle-item">
              <label className="set-row">
                <span><Power size={14} /> 开机静默启动</span>
                <Switch label="开机静默启动" checked={startup ?? false} disabled={startup === null || startupBusy} onChange={async enabled => {
                  setStartupBusy(true);
                  setStartupError("");
                  try { setStartup(await api.setStartup(enabled)); }
                  catch (error) { setStartupError(String(error)); }
                  finally { setStartupBusy(false); }
                }} />
              </label>
              <p className="muted small toggle-hint">登录 Windows 后在托盘中运行，不弹出主窗口；仅作用于当前电脑。</p>
              {startupError && <p className="small warn toggle-hint" role="alert">{startupError}</p>}
            </div>
            <label className="set-row">
              <span>
                <Power size={14} /> 关闭窗口时最小化到托盘
              </span>
              <Switch checked={settings.closeToTray} onChange={(v) => set("closeToTray", v)} />
            </label>
            <label className="set-row">
              <span>
                <Clipboard size={14} /> 监听剪贴板中的下载链接
              </span>
              <Switch checked={settings.clipboardWatch} onChange={(v) => set("clipboardWatch", v)} />
            </label>
            <label className="set-row">
              <span><Clipboard size={14} /> 复制下载链接时将新建任务窗口带到前台</span>
              <Switch label="复制下载链接时将新建任务窗口带到前台" disabled={!settings.clipboardWatch}
                checked={settings.clipboardWatch && settings.clipboardForeground} onChange={(v) => set("clipboardForeground", v)} />
            </label>
            <label className="set-row">
              <span>
                <Bell size={14} /> 下载完成时通知
              </span>
              <Switch checked={settings.notify} onChange={(v) => set("notify", v)} />
            </label>
            <label className="set-row">
              <span>
                <Zap size={14} /> 启动时继续未完成的任务
              </span>
              <Switch checked={settings.resumeOnStart} onChange={(v) => set("resumeOnStart", v)} />
            </label>
            {telemetry?.available && <div className="toggle-item">
              <label className="set-row">
                <span><Users size={14} /> 参与用户数统计</span>
                <Switch label="参与用户数统计" checked={telemetry.consent} onChange={async enabled => {
                  try { setTelemetry(await api.setTelemetry(enabled)); }
                  catch (error) { showToast(String(error)); }
                }} />
              </label>
              <p className="muted small toggle-hint">每天最多发送一次本机标识的加盐哈希，仅用于统计人数，不含下载内容。</p>
            </div>}
          </div>
        </Tile>

        <Tile icon={<Globe size={18} />} title="User-Agent" desc="浏览器扩展传入的真实 UA 始终优先" className="span-2">
          <Segmented value={settings.userAgent || customUa ? "custom" : "browser"} onChange={v => { setCustomUa(v === "custom"); if (v === "browser") void set("userAgent", ""); }} options={[{value:"browser",label:"跟随浏览器"},{value:"custom",label:"自定义"}]} />
          {(settings.userAgent || customUa) && <textarea aria-label="自定义 User-Agent" className="input mono" rows={3} value={ua} onChange={(e) => setUa(e.target.value)} onBlur={() => ua !== settings.userAgent && set("userAgent", ua.trim())} />}
          <p className="muted small">手动添加的任务默认使用当前 WebView 的 UA，自定义值仅作为默认值，不覆盖扩展转交的请求头。</p>
        </Tile>

        <Tile icon={<Copy size={18} />} title="数据备份" desc="导出或恢复任务与设置" className="span-2">
          <div className="set-row">
            <span className="muted small">导入前请先暂停所有下载任务</span>
            <div className="input-group">
              <button
                className="btn glass"
                onClick={async () => {
                  try {
                    const path = await pickExportPath("ndm-backup.json");
                    if (path) {
                      await api.exportData(path);
                      showToast("数据已导出");
                    }
                  } catch (e) {
                    showToast(String(e));
                  }
                }}
              >
                导出
              </button>
              <button
                className="btn glass"
                onClick={async () => {
                  try {
                    const path = await pickImportPath();
                    if (path) {
                      setPreview(await api.previewImport(path));
                    }
                  } catch (e) {
                    showToast(String(e));
                  }
                }}
              >
                导入
              </button>
            </div>
          </div>
        </Tile>

        <Tile icon={<RefreshCw size={18} />} title="更新与诊断" desc="自动检查、下载、校验、安装并重启" className="span-2">
          <div className="set-row"><span>自动更新</span><Switch label="自动更新" checked={settings.autoUpdate} onChange={v => set("autoUpdate", v)} /></div>
          <div className="set-row"><span>GitHub 不可达时自动尝试镜像</span><Switch label="更新镜像回退" checked={settings.updateMirrors} onChange={v => set("updateMirrors", v)} /></div>
          <p className="muted small">更新前保存任务，安装后自动恢复下载。镜像仅传输公开更新文件，安装前校验应用内置公钥与签名版本。</p>
          <div className="set-row">
            <span className="muted small">{update ? updateLabels[update.phase] : "尚未检查"}</span>
            <button className="btn glass" disabled={checking || updateBusy(update)} onClick={async () => {
              setChecking(true); setUpdateError("");
              try { setUpdate(await api.checkUpdate()); } catch (e) { setUpdateError(String(e)); }
              finally { setChecking(false); }
            }}>{checking || updateBusy(update) ? "更新中…" : "检查并更新"}</button>
          </div>
          {updateError && <p role="alert" className="err">{updateError}</p>}
          {update && <div>
            {update.error && update.error !== updateError && <p className="err" role="alert">{update.error}</p>}
            {update.phase === "downloading" && <p className="muted small">v{update.version} · {update.source} · <ProgressNumber value={update.downloaded} format={bytes} /> / {bytes(update.total)}</p>}
            {update.notes && <details className="update-notes"><summary>v{update.version} 更新说明</summary><ReleaseNotes text={update.notes} /></details>}
          </div>}
          <div className="set-row">
            <span className="muted small">诊断包含版本、任务状态和事件记录，不包含链接、Cookie、密码或文件名。</span>
            <button className="btn glass" onClick={async () => {
              try {
                const path = await pickExportPath("ndm-diagnostics.json");
                if (path) { await api.exportDiagnostics(path); showToast("诊断信息已导出"); }
              } catch (e) { showToast(String(e)); }
            }}>导出诊断</button>
          </div>
        </Tile>

        <div className="tile glass span-2 about-tile">
          <div className="about-logo">
            <img src="/app-icon.svg" alt="" />
          </div>
          <div>
            <div className="set-title">NDM {__APP_VERSION__}</div>
            <div className="muted small">Tauri 2 · 原生 libtorrent 2.1.1（BSD-3-Clause）</div>
            <div className="muted small">项目许可：尚未声明 · 第三方许可随安装包附带</div>
            <div className="muted small">{update ? updateLabels[update.phase] : "尚未检查更新"}{update?.checkedAt ? ` · ${dateTime(update.checkedAt)}` : ""}</div>
            <button className="about-link" onClick={() => api.openUrl(GITHUB_URL)}>
              <GithubMark /> github.com/fttawa/NDM
            </button>
          </div>
        </div>
      </section>
      <Modal open={!!preview} onClose={() => !importing && setPreview(null)} width={520}>
        <div className="modal-head"><div><h2>确认恢复备份</h2><p className="muted">当前任务和设置会被备份中的内容替换。</p></div></div>
        {preview && <>
          <p>当前 {preview.currentCount} 个任务 → 备份 {preview.taskCount} 个任务。</p>
          <p>设置变更：{preview.settingsChanges.map(k => settingLabels[k] ?? k).join("、") || "无"}。</p>
          <p className="muted small">替换前会自动保存当前数据备份。导入的未完成任务保持暂停，不移动或删除下载文件。</p>
        </>}
        <div className="modal-foot">
          <button className="btn glass" disabled={importing} onClick={() => setPreview(null)}>取消</button>
          <button className="btn solid" disabled={importing} onClick={async () => {
            if (!preview) return;
            setImporting(true);
            try {
              const backup = await api.importData(preview.ticket);
              await useStore.getState().reload(); setPreview(null);
              showToast(`已恢复，原数据备份：${backup}`);
            } catch (e) { showToast(String(e)); }
            finally { setImporting(false); }
          }}>{importing ? "恢复中…" : "备份当前数据并恢复"}</button>
        </div>
      </Modal>
    </div>
  );
}
