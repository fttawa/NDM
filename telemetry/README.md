# NDM 用户数统计服务

NDM 用来统计用户数的服务端，运行在 Cloudflare Worker + D1 上，与线上部署的是同一份代码，遵循仓库根目录的 [MIT 许可证](../LICENSE)。客户端代码见 [`telemetry.rs`](../src-tauri/src/telemetry.rs)。

## 收集什么

统计**默认关闭**，只有用户同意后才会上报，每天最多一次，可随时在「设置 → 行为」中关闭。

客户端只发送一个值：

```json
{ "id": "HMAC-SHA256(固定盐, Windows MachineGuid) 的 64 位十六进制" }
```

服务端保存该哈希，以及它首次、最近出现的日期和出现过的天数。哈希无法还原出 MachineGuid，但它是同一台电脑的固定标识，属于假名化数据，而非完全匿名。

不收集下载链接、文件名、系统版本、软件版本等任何其他内容。服务器处理请求时必然会接触到 IP，仅用于即时限流，不写入数据库，Worker 日志也已关闭。

## 防刷

- 以哈希为主键，同一 ID 重复上报只算一人
- 只接受 64 位小写十六进制，其余一律拒绝
- 每个 IP 每分钟约 5 次，超出返回 429
- 在至少两个不同日期出现过才计为用户；只出现过一天的 ID 约 30 天后删除

客户端开源，无法完全杜绝伪造，统计结果仅供参考。

## 部署

修改 `wrangler.jsonc` 中的域名与 `database_id` 后：

```bash
npx wrangler d1 create ndm-telemetry
npx wrangler d1 execute ndm-telemetry --remote --file schema.sql
npx wrangler deploy
```

查看每日人数（`dau` / `wau` / `mau` 为日活 / 周活 / 月活，`total` 为累计）：

```bash
npx wrangler d1 execute ndm-telemetry --remote --command "SELECT date(day * 86400, 'unixepoch') AS date, dau, wau, mau, total FROM daily ORDER BY day DESC LIMIT 30"
```

测试：`node --test index.test.mjs`（需要 Node.js 24）
