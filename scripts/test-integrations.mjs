// Exercise the built Windows app using disposable profiles, synthetic files and loopback only.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const exe = resolve(process.argv[2] || join(root, 'src-tauri/target/debug/ndm.exe'));
assert.ok(existsSync(exe), 'Build NDM first, or pass the path to ndm.exe');
const torrent = readFileSync(join(root, 'src-tauri/tests/fixtures/bt/v2.torrent'));
const magnet = 'magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567';
const payload = Buffer.from('NDM local integration test\n'.repeat(2048));
const temp = mkdtempSync(join(tmpdir(), 'ndm-integrations-'));
const host = '127.0.0.1';
const secret = randomUUID();
const token = `token:${secret}`;
const write = (file, data) => writeFileSync(file, JSON.stringify(data));
const read = file => JSON.parse(readFileSync(file, 'utf8'));
let phase = 1;
let child;
let received = 0;
const deviceRequests = [];
let torrentRequests = 0;
let lastFeedRequest = 0;

const item = (id, title, link) =>
  `<item><guid>${id}</guid><title>${title}</title><enclosure type="${link.endsWith('.torrent') ? 'application/x-bittorrent' : 'application/octet-stream'}" url="${link}"/></item>`;
const server = createServer((req, res) => {
  if (req.url === '/feed' || req.url === '/empty') {
    if (req.url === '/empty') lastFeedRequest = phase;
    const entries = req.url === '/feed' ? [
      item('old', 'Show E00 1080p', '/old.bin'),
      item('new', 'Show E01 1080p', '/new.bin'),
      item('low', 'Show E01 720p', '/low.bin'),
      item('excluded', 'Show E02 1080p trailer', '/trailer.bin'),
      item(`torrent-${phase === 3 ? 'again' : 'original'}`, 'Show E03 1080p', '/sample.torrent'),
      phase === 1 ? '<item><guid>late</guid><title>Show E04 1080p</title></item>' : item('late', 'Show E04 1080p', '/late.bin'),
    ] : phase === 1 ? [] : [item(`magnet-${phase}`, 'Episode HD', magnet)];
    res.setHeader('Content-Type', 'application/rss+xml');
    res.end(`<rss version="2.0"><channel><title>NDM</title>${entries.join('')}</channel></rss>`);
  } else if (req.url === '/sample.torrent') {
    torrentRequests++;
    if (phase === 1) res.writeHead(503).end();
    else res.end(torrent);
  } else if (req.url === '/rpc.bin') {
    if (req.headers['user-agent'] !== 'NDM-Test' || req.headers.referer !== `${base}/` || req.headers['x-test'] !== 'local') {
      res.writeHead(403).end();
      return;
    }
    received++;
    res.end(payload);
  } else if (req.url === '/export') {
    deviceRequests.push(req.headers.range);
    if (req.headers.range) return req.socket.destroy();
    res.setHeader('Content-Disposition', 'attachment; filename="device.log"');
    res.setHeader('Accept-Ranges', 'bytes');
    res.end(payload);
  } else if (req.url === '/new.bin') {
    res.end(payload);
  } else {
    res.writeHead(404).end();
  }
});
server.listen(0, host);
await once(server, 'listening');
const base = `http://${host}:${server.address().port}`;

async function freePort() {
  const probe = createServer().listen(0, host);
  await once(probe, 'listening');
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  return port;
}

async function until(label, condition) {
  const limit = Date.now() + 45000;
  while (Date.now() < limit) {
    if (child.exitCode !== null) throw Error(`NDM exited (${child.exitCode}) while waiting for ${label}`);
    if (await condition()) return;
    await delay(150);
  }
  throw Error(`Timed out waiting for ${label}`);
}

async function stop() {
  if (child && child.exitCode === null && !child.killed) {
    const done = once(child, 'exit');
    child.kill();
    await done;
  }
}

let rss = { feeds: [
  { id: 'series', url: `${base}/feed`, seen: ['old'], include: 'show E\\d+ 1080p', exclude: 'trailer', regex: true,
    saveDir: join(temp, 'Series'), autoDownload: true },
  { id: 'empty', url: `${base}/empty`, include: 'episode hd', saveDir: join(temp, 'Other'), autoDownload: true },
] };

try {
  for (; phase <= 3; phase++) {
    const data = join(temp, `profile-${phase}`);
    mkdirSync(data);
    const port = await freePort();
    const settings = { downloadDir: join(data, 'Downloads'), notify: false, proxyMode: 'none', autoUpdate: false,
      browserIntegration: false, clipboardWatch: false, glass: 'none',
      bt: { dht: false, pex: false, upnp: false, lsd: false, bootstrapNodes: [], trackers: [] } };
    if (phase > 1) {
      // Keep BT fixtures queued, with no external peer discovery. Only the RSS history
      // survives between these profiles, simulating deletion of all application tasks.
      const now = new Date();
      const minute = now.getHours() * 60 + now.getMinutes();
      settings.downloadWindow = { enabled: true, start: (minute + 90) % 1440, end: (minute + 100) % 1440 };
      for (const feed of rss.feeds) {
        feed.lastChecked = null;
        // On the third run, even losing the recent item cache must not cause re-downloads.
        if (phase === 3) feed.seen = feed.id === 'series' ? ['old'] : [];
      }
    }
    write(join(data, 'settings.json'), settings);
    write(join(data, 'aria2.json'), { enabled: true, port, secret });
    const feedFile = join(data, 'rss.json');
    write(feedFile, rss);
    const env = { ...process.env, NDM_DATA_DIR: data, WEBVIEW2_USER_DATA_FOLDER: join(data, 'webview') };
    delete env.NDM_TELEMETRY_URL;
    child = spawn(exe, ['--background'], { env, windowsHide: true, stdio: ['ignore', 'inherit', 'inherit'] });
    const rpc = async body => {
      const response = await fetch(`http://${host}:${port}/jsonrpc`, {
        method: 'POST', headers: { 'Content-Type': 'application/json', Origin: 'https://example.com' },
        body: JSON.stringify(body), signal: AbortSignal.timeout(5000),
      });
      assert.equal(response.status, 200);
      assert.equal(response.headers.get('access-control-allow-origin'), '*');
      return response.json();
    };
    const call = (method, ...args) => ({ jsonrpc: '2.0', id: method, method, params: [token, ...args] });
    await until('Aria2 RPC', async () => {
      const info = await rpc(call('aria2.getVersion')).catch(() => null);
      return !!info?.result?.version;
    });
    if (phase === 1) {
      const result = await rpc([
        call('aria2.addUri', [`${base}/rpc.bin`, `${base}/mirror.bin`],
          { dir: 'FromWeb', out: 'sample.bin', header: ['X-Test: local'], 'user-agent': 'NDM-Test', referer: `${base}/` }),
        call('aria2.addUri', [magnet], { pause: 'true' }),
        call('aria2.addTorrent', torrent.toString('base64'), [], { pause: 'true' }),
        { id: 'denied', method: 'aria2.addUri', params: [['https://example.com/denied']] },
      ]);
      assert.equal(result.length, 4);
      for (const response of result.slice(0, 3)) assert.match(response.result, /^[0-9a-f]{16}$/);
      assert.equal(result[3].error.message, 'Unauthorized');
      await until('RPC file', async () => (await rpc(call('aria2.tellStatus', result[0].result))).result.status === 'complete');
      assert.equal(received, 1, 'a complete response must not consume a one-time download URL twice');
      assert.deepEqual(readFileSync(join(settings.downloadDir, 'FromWeb/sample.bin')), payload);
      const device = await rpc(call('aria2.addUri', [`${base}/export`]));
      assert.ok(device.result);
      await until('device export', () => existsSync(join(settings.downloadDir, 'device.log')));
      assert.deepEqual(deviceRequests, ['bytes=0-', undefined]);
      assert.deepEqual(readFileSync(join(settings.downloadDir, 'device.log')), payload);
      console.log('PASS  HTTP device export after a closed Range request, no duplicate GET');
      const multi = await rpc({ jsonrpc: '2.0', id: 1, method: 'system.multicall', params: [
        result.slice(1, 3).map(({result: gid}) => ({ methodName: 'aria2.tellStatus', params: [token, gid, ['status']] })),
      ] });
      assert.deepEqual(multi.result, [[{ status: 'paused' }], [{ status: 'paused' }]]);
      console.log('PASS  RPC with extension integration off, headers, file bytes, batch, magnet, torrent and multicall');
    }
    // Poll the server first. On Windows, reading rss.json while NDM is replacing
    // it can make the test itself block a legitimate update.
    await until('scheduled RSS requests', () => lastFeedRequest === phase);
    await until('saved RSS refresh', async () => {
      await delay(500);
      const saved = read(feedFile);
      if (!saved.feeds.every(f => f.lastChecked)) return false;
      rss = saved;
      return true;
    });
    assert.equal(torrentRequests, phase);
    if (phase === 1) {
      assert.match(rss.feeds[0].lastError, /503/);
      assert.ok(!rss.feeds[0].seen.includes('torrent-original'), 'a failed download must be retried');
      assert.ok(rss.feeds[1].initialized, 'an empty first refresh must establish a baseline');
      await until('RSS file', () => existsSync(join(temp, 'Series/new.bin')));
      assert.deepEqual(readFileSync(join(temp, 'Series/new.bin')), payload);
      renameSync(join(temp, 'Series/new.bin'), join(temp, 'moved.bin'));
    } else {
      assert.equal(rss.feeds[0].lastError, null);
      assert.equal(rss.feeds[1].lastError, null);
    }
    await stop();
    const db = new DatabaseSync(join(data, 'state.db'), { readOnly: true });
    const tasks = db.prepare('SELECT payload FROM tasks').all().map(row => JSON.parse(row.payload));
    db.close();
    assert.equal(tasks.length, [0, 5, 3, 0][phase]);
    if (phase === 2) {
      assert.ok(tasks.every(t => t.status === 'waiting'));
      assert.equal(tasks.find(t => t.url === `${base}/late.bin`).saveDir, join(temp, 'Series'));
      assert.equal(tasks.find(t => t.torrent?.version === 2).saveDir, join(temp, 'Series'));
      assert.equal(tasks.find(t => t.torrent?.version === 1).saveDir, join(temp, 'Other'));
    }
    console.log(`PASS  RSS ${phase}/3 — ${['', 'rule filtering, independent directory and retryable error', 'empty initial feed, late enclosure, torrent retry and moved-file history', 'new GUIDs with the same info hashes, no tasks recreated'][phase]}`);
  }
} finally {
  await stop();
  server.close();
  const target = realpathSync(temp);
  assert.equal(dirname(target), realpathSync(tmpdir()));
  assert.match(basename(target), /^ndm-integrations-[\w-]+$/);
  // WebView2 can keep writing cache files briefly after the parent process exits.
  await delay(1500);
  await rm(target, { recursive: true, force: true, maxRetries: 15, retryDelay: 200 });
}
