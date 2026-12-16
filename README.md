<p align="center">
  <img src="docs/banner.png" alt="NDM — 你的下一代开源高速下载器" width="100%" />
</p>

<p align="center">
  <a href="https://github.com/fttawa/NDM/releases"><img src="https://img.shields.io/github/v/tag/fttawa/NDM?label=version&color=3a3a3d&style=flat-square" alt="version" /></a>
  <img src="https://img.shields.io/badge/platform-Windows-3a3a3d?style=flat-square" alt="platform" />
  <img src="https://img.shields.io/badge/Tauri-2-3a3a3d?style=flat-square" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/Rust-engine-3a3a3d?style=flat-square" alt="Rust" />
</p>

<p align="center">
  多线程分段 · 动态分段 · SQLite 持久化 · 浏览器接管 · OpenList 整目录下载
</p>

---

官网：https://fttawa.github.io/NDM/

NDM 是一个基于 Tauri 2 + Rust 的多线程下载管理器，目标是成为 IDM 的开源替代品。界面参考 Motrix，采用 Bento Grid 布局、深色中性灰与毛玻璃材质，支持 HTTP、HLS 与 BT 下载。

<p align="center">
  <img src="docs/screenshot.png" alt="NDM 主界面" width="100%" />
</p>

## ✨ 特性

| | |
| --- | --- |
| **多连接加速** | 每个任务 1–32 条连接，强制 HTTP/1.1，每个分段独占一条 TCP 连接 |
| **动态分段** | 空闲连接自动拆分剩余最多的分段接手，跑到最后也不掉速 |
| **连接超频** | 实测请求到服务器开始传输的延迟，预判即将传完或重试中的连接，提前补上新连接（最多加开连接数的一半）防止掉速 |
| **断点续传** | 分段进度持久化，崩溃或重启后从断点继续；服务器不支持 Range 时自动降级单连接 |
| **过期链接刷新** | 验证文件大小与 ETag / 修改时间后替换链接，沿用已有分段 |
| **SQLite 存储** | 任务与设置使用 SQLite 保存，旧版 JSON 自动迁移；支持导入导出与损坏恢复 |
| **浏览器接管** | Chrome / Edge 扩展在「另存为」弹出前拦截下载，连同 Cookie、Referer、UA 一起转交 |
| **Aria2 RPC** | 网页或脚本通过本机端口和密钥，把链接、磁力或种子直接送入 NDM 队列 |
| **RSS / Atom 订阅** | 按关键词或正则表达式自动追更，支持手动勾选、按源设置目录和持久去重 |
| **IDM 式小卡片** | 置顶可选并记住选择，支持最小化；点击「开始下载」原地展开为进度窗口 |
| **下载历史视图** | 卡片 / 紧凑列表、百分比开关，按时间、名称、类型或大小排序，按日期、类型或状态分组 |
| **计划任务** | 定时开始、每日允许下载时段，以及本次全部完成后的关机 / 睡眠 |
| **OpenList / AList** | 一键爬取当前文件夹（可含子文件夹），勾选后批量下载，保留目录结构与真实文件名 |
| **批量管理** | 复选框多选，Shift 连选、Ctrl+A 全选，批量开始 / 暂停 / 重新下载 / 删除 |
| **网络** | 全局限速、并发队列、系统代理 / 手动 HTTP · SOCKS5 代理 |
| **磁力与 BT** | BTv1、BTv2 和混合种子；内置原生 libtorrent 内核，支持校验与恢复 |
| **桌面体验** | 系统托盘、完成通知、剪贴板监听、亚克力 / 云母窗口材质 |
| **静默启动** | 可选开机启动到托盘；浏览器下载时按需唤起 NDM，失败后交还浏览器 |

## 📦 安装

前往 [Releases](https://github.com/fttawa/NDM/releases) 下载 `NDM_x.y.z_x64-setup.exe` 安装即可（Windows 10 / 11，需要 WebView2，系统一般已自带）。

## 🧩 浏览器扩展

`extension/` 是 Chrome / Edge 扩展（MV3），安装包里也附带一份（设置 → 浏览器集成 → 打开扩展目录）。

1. 打开 `chrome://extensions`（Edge 为 `edge://extensions`），开启「开发者模式」
2. 点击「加载已解压的扩展程序」，选择扩展目录

扩展功能：

- 浏览器下载开始前拦截并转交 NDM；NDM 未运行时先尝试后台启动，无法唤起或连接超时后交还浏览器下载
- 右键链接 / 图片 / 视频：「使用 NDM 下载」
- 弹出面板可设置拦截开关、最小文件大小、文件类型、排除网站
- 在 OpenList / AList 页面，从扩展弹窗或右键菜单「下载当前文件夹」，使用当前登录身份与文件夹密码读取列表

在 NDM「设置 → 行为」中可开启「开机静默启动」，登录 Windows 后仅在托盘运行，默认关闭。该选项保存在当前 Windows 用户的启动项中，不随任务备份迁移。

扩展「下载时尝试启动 NDM」默认开启。安装器会为 Chrome / Edge / Chromium 注册原生消息启动通道，扩展仅在实际下载请求时唤起主程序，状态检查不会启动 NDM。并发下载共用一次唤起，最多等待约 10 秒；失败后原下载交还浏览器。右键下载和视频 / OpenList 转交也支持按需唤起。

升级到包含此功能的版本后，请同时更新主程序和附带扩展，允许新增的「与协作的本地应用通信」权限。扩展 ID 固定为 `poafjagbgkfejcpciemakblkdagcfdch`；如果原来的已解压扩展 ID 不同，请先移除旧扩展，再从新版安装目录加载，避免旧、新两份同时拦截。不要单独复制主程序 EXE 替代完整安装，启动通道需要安装器注册。

> 扩展接入默认监听 `127.0.0.1:16800`，仅接受浏览器扩展或本机程序的请求。网页和脚本可单独启用下面的 Aria2 RPC 接口。

## 从网页或脚本发送到 NDM

1. 打开「设置 → 通用设置 → Aria2 RPC」，开启「启用 Aria2 RPC」。默认关闭，首次使用会生成随机密钥。若端口被占用，可改用其他端口。修改后点击「应用配置」。
2. 将 RPC 地址（默认 `http://127.0.0.1:6800/jsonrpc`）和密钥分别复制到可信的网页工具或脚本。若工具分栏填写，主机填 `127.0.0.1`，端口填 `6800`，路径填 `/jsonrpc`，密钥栏直接粘贴密钥原文。
3. 保持 NDM 运行或驻留托盘，在网页上选择「发送到 Aria2」。任务直接进入 NDM 的下载队列，遵循并发、限速和计划时段。无需安装 aria2c 或 NDM 浏览器扩展。

编写脚本时，用 HTTP POST 发送 JSON-RPC 请求。将示例中的密钥、链接和文件名换成实际值。成功时 `result` 是一个 16 位十六进制任务标识（GID）。

```json
{
  "jsonrpc": "2.0",
  "id": "download-1",
  "method": "aria2.addUri",
  "params": ["token:你的密钥", ["https://example.com/file.zip"], { "out": "file.zip" }]
}
```

- 支持 `aria2.addUri`（HTTP、HTTPS、磁力）、`aria2.addTorrent`（Base64 编码的种子）、JSON-RPC 批量请求和 `system.multicall`。每个子调用都要携带自己的 `token:` 参数。同一 `addUri` 的多个地址视为同一文件的镜像，使用首个地址。要下载多个文件，请分成多个调用。
- 支持 `out`、`dir`、`header`、`referer`、`user-agent`、`split`、`max-connection-per-server` 和 `pause` 等常用选项。文件保存在默认下载目录或其子目录，超出此范围的路径会被拒绝。端口和密钥变更立即生效。
- 可通过 `aria2.getVersion` 测试连接，通过 `aria2.tellStatus` 查询 GID 的基本进度。`aria2.getGlobalStat` 和 `aria2.getGlobalOption` 提供部分统计与配置。接口用于接收任务，仅支持 HTTP POST，不提供 WebSocket、XML-RPC 或完整的远程管理功能。
- 服务只监听本机。持有密钥的网页可直接提交下载，请只向可信工具提供密钥。关闭服务后已添加的任务继续保留。配置和密钥单独保存在数据目录的 `aria2.json`，不随任务备份导出或导入。

## RSS / Atom 订阅与自动追更

在侧栏「订阅」中添加订阅地址，可随时编辑或删除。每个源可分别设置保存目录和刷新间隔（5–1440 分钟，默认 30 分钟）。目录留空时使用默认下载目录。支持磁力链接、`.torrent` 种子和普通文件附件。

- **手动下载**。首次成功刷新只列出已有条目。勾选所需条目后点击「下载选中」，全选会跳过已添加和没有下载链接的条目。
- **自动下载**。开启「启用定时刷新」和「自动下载符合规则的新条目」，让 NDM 保持运行或驻留托盘。此后刷新时，新出现且符合规则的条目会自动入队。获取种子失败时，下次刷新重试。
- **匹配标题**。关键词用空格分隔，包含词需全部出现，排除词命中任意一个就跳过。留空表示不限制。也可选用正则表达式，例如 `S\d+E\d+.*1080p`。两种模式都忽略大小写。
- **避免重复**。条目成功入队后会记入历史，同一个源按条目标识去重，种子还会按 Info Hash 跨源去重。删除任务、移动或删除文件后，自动刷新不会再添加这些资源。删除订阅会保留下载任务和历史。

订阅和历史保存在数据目录的 `rss.json`，与任务备份分开。迁移时请先退出 NDM，再单独复制此文件。订阅地址可能含有访问凭据，请妥善保管。

## 📊 用户数统计

默认关闭，同意后才会上报：每天最多发送一次本机标识（MachineGuid）的加盐哈希，仅用于统计用户数，可随时在「设置 → 行为」中关闭。客户端与服务端全部开源，详见 [`telemetry/`](telemetry/README.md)。

## 🛠️ 开发

需要 Node.js / pnpm、Rust、Visual Studio C++ Build Tools / Windows SDK，以及 CMake、Ninja、Perl 和 NASM。Perl / NASM 仅用于编译静态 OpenSSL。`tauri dev` 和 `tauri build` 会自动下载并校验固定版本的原生依赖，首次构建较慢，后续复用 `.native-build/` 缓存。整个构建与运行流程不使用 Python。

```bash
pnpm install
pnpm tauri dev
```

只调 UI 时可以运行 `pnpm dev`，在浏览器中打开 http://localhost:1420（使用内置 mock 数据）。

| 环境变量 | 作用 |
| --- | --- |
| `NDM_DATA_DIR` | 使用独立数据目录，同时跳过单实例限制，便于与已安装的 NDM 并行测试 |
| `NDM_BRIDGE_PORT` | 更换扩展接入端口（默认 16800） |

测试前先运行 `pnpm build:bt-helper`。随后运行 `cargo test`（在 `src-tauri/` 下，下载引擎与 BT 元数据 / 路径校验）、`node scripts/test-bt-engine.mjs`（原生内核的 BTv1 / BTv2 / 混合种子本机传输测试）、`node extension/rules.test.mjs`（扩展拦截规则）。

验证 Aria2 RPC 与 RSS 联动可运行 `pnpm tauri build --debug --no-bundle`，再用 Node.js 22.13 及以上版本运行 `node scripts/test-integrations.mjs`。也可将完整安装目录中的 `ndm.exe` 路径作为参数传入。测试使用独立临时目录、本地 HTTP 服务和合成种子，覆盖脚本入队、文件内容、规则过滤、重试和跨进程去重。

### 打包

```bash
pnpm tauri build
```

产物位于 `src-tauri/target/release/bundle/nsis/`。正式构建需通过环境变量 `TAURI_SIGNING_PRIVATE_KEY` 和 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 提供更新签名密钥；公钥固定在 Tauri 配置中，私钥不得提交到仓库。

推送版本标签后，Release 工作流使用 GitHub Actions Secret 中的私钥签名，上传安装包、`.sig` 与 `latest.json`；确认自动更新附件完整后发布。私钥只用于构建签名，应用只包含公钥。

### 项目结构

```
src/            React 19 前端（zustand、lucide-react）
src-tauri/      Rust 后端：下载引擎、任务管理、扩展桥接、确认卡片窗口
native/bt/      原生 C++ libtorrent 桥接程序与仅供测试的本机做种端
scripts/        原生内核构建脚本与 BT 传输测试
extension/      Chrome / Edge 扩展（MV3）
docs/           官网（GitHub Pages）与 README 图片，头图源文件在 docs/banner/
```

## 📁 数据位置

任务与设置保存在 `%APPDATA%\com.ndm.app\state.db`（SQLite）。从旧版本升级时，首次启动会自动迁移同目录下的 `tasks.json` 和 `settings.json`。
设置页支持将任务与设置导出为 JSON 备份，也可以在暂停下载后恢复备份。若数据库损坏，启动时会自动把原文件重命名为 `state.db.corrupt-时间戳` 后重建。


## 数据恢复、诊断与版本检查

- 设置 → 数据备份：选择备份后先预览任务数量和设置变更；确认后自动生成 `before-import-*.json` 原数据备份，再用事务替换任务与设置。导入的未完成任务保持暂停，不移动下载文件。
- 数据库版本不兼容、被占用或权限不足时会保留原库并报告错误，仅确认损坏时才隔离重建。
- 设置 → 更新与诊断：默认在启动后及每 6 小时检查签名更新，自动下载、校验内置公钥与签名版本，保存任务后静默安装并重启；安装后恢复原有下载任务。失败后每 15 分钟重试，可关闭自动更新。v0.3.0 及更早版本需手动安装 v0.3.1 一次。
- GitHub 更新服务或安装包不可达时，自动依次尝试 ghfast.top 与 gh-proxy.com 镜像。镜像只接收公开 Release 文件请求，签名与版本校验不变；可在设置中关闭镜像回退。更新请求沿用代理设置。
- User-Agent 默认跟随当前 WebView 的浏览器标识，扩展任务始终优先使用捕获的真实请求头；可为手动任务设置默认 UA。
- 诊断导出只包含版本、系统架构、数字任务状态和事件代码，不包含任务 URL、Cookie、代理密码、文件名或保存路径。事件记录保存在数据目录的 `diagnostics.jsonl`，按大小轮换。
- 完整数据备份包含原始任务链接、请求头与设置，请妥善保存。

## 过期链接刷新

- 普通 HTTP(S) 下载失败后，可在任务卡点击「更新链接」；已暂停或失败的任务也可从详情中打开。粘贴新链接，点击「验证并更新」，验证通过后任务保持暂停，点击继续即可续传。
- 保留进度要求新旧链接均支持分段下载、文件大小一致，且强 ETag 或修改时间一致。验证失败时保留原链接和进度；旧任务未保存文件标识、本地分段文件缺失或资源已变化时，可明确勾选「从头下载，清除已有进度」。文件名与保存目录保持原样。
- 新链接与旧链接的站点或端口不同，不会转发旧链接的 Cookie、Authorization 等登录信息。需要新站点登录凭据的资源可通过浏览器扩展重新添加。HLS 和 BT 任务暂不支持此操作。

## 计划任务与下载视图

- 新建任务选择「定时开始」，或暂停后在任务详情中设置时间。计划随 SQLite 保存，重启后即使关闭「启动时恢复下载」，已有定时任务仍会到点进入队列；手动暂停的任务保持暂停。
- 设置 → 计划任务：设置每日允许下载时段，支持跨午夜，按系统本地时间运行。时段外停止下载，时段内自动继续；HTTP 沿用分段，BT 由内核恢复，HLS 从头下载。NDM 需要保持打开或驻留托盘，不能自动唤醒电脑。
- 「全部完成后」可为本次运行启用关机或睡眠。启用后须有任务成功完成，且全部任务成功、连接退出，才开始 60 秒倒计时；失败、暂停和等待中的任务会阻止执行。可随时取消，重启后自动关闭此选项，不强制关闭其他应用。
- 下载页右上「视图与排序」可选择卡片或紧凑列表，切换下载百分比、排序方向和分组。偏好会保存；已完成任务不再显示进度条，紧凑列表展示名称、时间、大小、目录、状态和快捷操作。
- 浏览器下载小窗默认不置顶，右上图钉切换并记住选择；也可从设置 → 浏览器集成修改。确认、进度和批量下载小窗都支持最小化，最小化后继续下载。

## 视频嗅探与 HLS 下载


- 浏览器扩展面板提供「当前页面的视频」列表。播放视频后点击刷新，可转交检测到的 MP4、WebM、MOV 或 m3u8 资源；嗅探可单独关闭，并遵守排除网站设置，不记录无痕标签页。资源列表按标签页隔离，导航和关闭标签页时清理，仅保留最近 100 项。
- 更新已安装的扩展后，需要在 `chrome://extensions` / `edge://extensions` 重新加载，允许新增的网络请求观察权限。浏览器刷新视频页面后即可开始嗅探；不支持将 `blob:` 地址直接转成下载链接。
- 主窗口新建任务支持直接粘贴 m3u8；不带扩展名的播放列表可手动开启「HLS / m3u8 视频」。点击「解析清晰度」可选择主播放列表中的清晰度，默认按带宽选择最高可用项。扩展转交的 HLS 默认自动选择。
- 支持未加密、已结束的 HLS 点播：TS 分片按序合并为 `.ts`，fMP4 初始化分片和媒体分片合并为 `.mp4`；支持相对地址、重定向和字节范围。无需安装 FFmpeg，不进行转码。分片按顺序下载，共用代理、队列与全局限速；失败自动重试。
- HLS 暂停后继续会从头下载，传输期间显示已下载字节，结束后确定最终大小。直播、AES-128 / SAMPLE-AES / DRM、独立音视频轨、时间线切换和初始化分片切换会报告暂不支持，不生成成功文件。

验证命令：`node --test extension/media.test.mjs extension/sniffer.test.mjs`、`cargo test --manifest-path src-tauri/Cargo.toml hls::tests`。测试使用仓库内的三秒合成音视频样本与本地 HTTP 服务，不访问外部视频站点。

## 磁力与 BT 种子下载

- BTv1、BTv2 与混合种子统一使用原生 C++ libtorrent 2.1.1。内核及 OpenSSL 静态链接为一个程序，作为隐藏子进程运行，通过私有标准输入 / 输出通信，任务停止或主程序关闭后退出，无需额外客户端或语言运行时。
- 新建任务可粘贴 `magnet:?xt=urn:btih:…` 或纯 BTv2 的 `magnet:?xt=urn:btmh:1220…`（SHA-256，支持批量），或点击「打开种子文件」选择本地 `.torrent`，下载种子包含的全部文件。
- 支持 BTv1、BTv2 与混合种子，种子文件限制 16 MiB；磁力元数据解析超时后可重试。磁力可通过 DHT 和自带 Tracker 寻找 Peer，资源无在线 Peer 时需要等待。
- 每个任务使用独立内容文件夹，任务卡显示 BT 标识、Peer 数和下载进度，详情可查看 Info Hash 与文件列表。元数据保存在 SQLite 和完整备份中，原始 `.torrent` 移动或删除后仍可续传。
- 与其他下载共用队列、暂停/继续、失败重试和完成通知。继续或重启时重新校验已有分片，修复损坏内容；显式「重新下载」使用新目录并保留旧内容。下载期间遵循 BT 协议上传已取得的分片，完成后停止连接与做种。
- BT 默认直接联网，可在「设置 → BT 下载」开启独立的 SOCKS5 代理，填写主机、端口及可选用户名 / 密码。Peer、Tracker 经代理，Tracker 域名由代理解析；DHT、UDP Tracker 和 uTP 需要代理支持 UDP ASSOCIATE。DHT 引导节点的域名仍由系统 DNS 解析，可改填 IP 地址；后续 DHT 数据经代理传输。代理连接或认证失败时不会回退直连，代理模式暂时关闭局域网发现与自动端口映射。修改代理并应用后，正在运行的 BT 任务自动重新连接并校验已有分片。
- BT 代理独立于 HTTP / HLS 代理，配置和凭据随本地设置与完整备份保存。HTTP / HLS 与 BT 按活跃任务数分配设置中的限速额度，各 BT 任务可动态调整限速，不再要求 16 KiB/s 最低配额。
- 「设置 → BT 下载」提供独立配置页：DHT、PEX、局域网发现、UPnP / NAT-PMP、每任务 Peer 上限与上传限速。点击「应用配置」保存到 SQLite，并实时应用到正在运行的 BT 任务；备份导入导出包含这些设置。
- 默认开启 DHT / PEX，内置 3 个 DHT 引导节点和 3 个公共 Tracker。引导节点与补充 Tracker 可按行编辑、清空补充 Tracker，或恢复默认；公共节点的可用性取决于网络与服务状态。补充 Tracker 与种子 / 磁力自带的地址合并去重，不写入种子缓存；私有种子只使用原有 Tracker，并禁用该种子的 DHT / PEX 公告。
- 点击 BT 任务打开专属详情页，包含概览、文件与 Tracker 标签：实时显示下载 / 上传速度、本次上传量、已连接 Peer / 种子数、DHT 路由表节点数、分片进度、文件大小与分片完成量、Tracker 公告状态。暂停后不保留实时连接状态，继续时重新校验；旧任务首次查看时会从缓存元数据补齐文件信息。
- 删除任务默认保留内容；勾选删除文件时仅删除种子列出的文件和空目录，保留额外放入的文件。重复 Info Hash 会提示使用已有任务；不安全的文件名和符号链接路径会被拒绝。

验证：先运行 `pnpm build:bt-helper`，再运行 `cargo test --manifest-path src-tauri/Cargo.toml torrent::tests` 与 `node scripts/test-bt-engine.mjs`，使用本机真实做种端与下载端，验证 BTv1 / BTv2 / 混合种子的磁力元数据解析、多文件传输、暂停取消、重启后校验修复、SOCKS5 认证 / TCP 与 UDP 转发、代理端域名解析及删除文件边界，不访问公网资源。测试可传入 `--helper 路径` 验证安装包解压出的内核。内核依赖的许可随安装包保存在 `licenses/`。
