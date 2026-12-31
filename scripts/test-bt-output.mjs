// Exercise Rust task management and native output mapping with isolated Windows profiles.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { createServer, request } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve, toNamespacedPath } from 'node:path';
import { createInterface } from 'node:readline';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const exe = resolve(process.argv[2] || join(root, 'src-tauri/target/debug/ndm.exe'));
const fixture = join(root, '.native-build/build/bin/ndm-bt-fixture.exe');
assert.ok(existsSync(exe), 'Build NDM first, or pass the path to ndm.exe');
assert.ok(existsSync(fixture), 'Build the native test fixture first');
const temp = mkdtempSync(join(tmpdir(), 'ndm-output-'));
const data = join(temp, 'profile');
const downloads = join(temp, 'Downloads');
const seeders = [];
const infos = [];
const payload = Buffer.from('RSS flat HTTP output\n'.repeat(4096));
const secret = randomUUID();
let child;
let flatRequests = 0;

const server = createServer((req, res) => {
  const route = new URL(req.url, 'http://localhost');
  if (route.pathname.startsWith('/tracker/')) {
    const info = infos[Number(route.pathname.split('/').pop())];
    if (!info) return res.writeHead(503).end();
    const port = Number(new URL(info.url).searchParams.get('x.pe').split(':').pop());
    return res.end(Buffer.concat([
      Buffer.from('d8:intervali60e5:peers6:'),
      Buffer.from([127, 0, 0, 1, port >> 8, port & 255]),
      Buffer.from('e'),
    ]));
  }
  if (route.pathname === '/grouped' || route.pathname === '/flat') {
    const grouped = route.pathname === '/grouped';
    res.setHeader('Content-Type', 'application/rss+xml');
    return res.end(`<rss version="2.0"><channel><title>${grouped ? 'Series A' : 'Plain feed'}</title>
      <item><guid>new</guid><title>Episode HD</title><enclosure url="${grouped ? '/grouped.bin' : '/flat.bin'}"
      type="application/octet-stream"/></item>
      </channel></rss>`);
  }
  if (route.pathname === '/grouped.bin') return res.end(payload);
  if (route.pathname === '/flat.bin') {
    flatRequests++;
    return res.end(payload);
  }
  res.writeHead(404).end();
});

async function freePort() {
  const probe = createServer().listen(0, '127.0.0.1');
  await once(probe, 'listening');
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  return port;
}

async function until(label, condition, timeout = 60000) {
  const deadline = Date.now() + timeout;
  let networkError;
  while (Date.now() < deadline) {
    if (child?.exitCode !== null && child?.exitCode !== undefined) {
      throw Error(`NDM exited (${child.exitCode}) while waiting for ${label}`);
    }
    try {
      if (await condition()) return;
    } catch (error) {
      if (!['ECONNRESET', 'ECONNREFUSED', 'ETIMEDOUT'].includes(error.code)) throw error;
      networkError = error;
    }
    await delay(200);
  }
  throw Error(`Timed out waiting for ${label}`, { cause: networkError });
}

async function stop() {
  if (child && child.exitCode === null && !child.killed) {
    const done = once(child, 'exit');
    child.kill();
    await done;
  }
}

function startApp(profile = data) {
  const env = {
    ...process.env,
    NDM_DATA_DIR: profile,
    NDM_BT_LOCAL_TEST: '1',
    WEBVIEW2_USER_DATA_FOLDER: join(profile, 'webview'),
  };
  delete env.NDM_TELEMETRY_URL;
  child = spawn(exe, ['--background'], { env, windowsHide: true, stdio: ['ignore', 'inherit', 'inherit'] });
}

try {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const base = `http://127.0.0.1:${server.address().port}`;
  for (const [index, mode] of ['v1-single', 'v2-single', 'v2'].entries()) {
    const seed = spawn(fixture, [join(temp, `seed-${index}`), mode, `${base}/tracker/${index}`],
      { windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'] });
    seeders.push(seed);
    const lines = createInterface({ input: seed.stdout });
    const [line] = await Promise.race([
      once(lines, 'line'),
      once(seed, 'exit').then(([code]) => { throw Error(`Fixture exited ${code}`); }),
      delay(15000, null, { ref: false }).then(() => { throw Error('Fixture startup timed out'); }),
    ]);
    const info = JSON.parse(line);
    assert.equal(info.type, 'fixture', line);
    infos.push(info);
  }
  mkdirSync(data);
  mkdirSync(downloads);
  writeFileSync(join(downloads, 'keep.txt'), 'unrelated content');
  const port = await freePort();
  const write = (name, value) => writeFileSync(join(data, name), JSON.stringify(value));
  write('settings.json', {
    downloadDir: downloads, maxConcurrent: 4, notify: false, proxyMode: 'none', autoUpdate: false,
    browserIntegration: false, clipboardWatch: false, glass: 'none', resumeOnStart: true,
    bt: { dht: false, pex: false, upnp: false, lsd: false, bootstrapNodes: [], trackers: [] },
  });
  write('aria2.json', { enabled: true, port, secret });
  write('rss.json', { feeds: [
    { id: 'grouped', url: `${base}/grouped`, subfolder: true, initialized: true, autoDownload: true },
    { id: 'flat', name: 'Plain feed', url: `${base}/flat`, initialized: true, autoDownload: true },
  ] });
  const rpc = (method, ...params) => new Promise((resolve, reject) => {
    const body = JSON.stringify({ jsonrpc: '2.0', id: method, method, params: [`token:${secret}`, ...params] });
    const req = request({
      hostname: '127.0.0.1', port, path: '/jsonrpc', method: 'POST', agent: false,
      headers: { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body) },
    }, response => {
      let text = '';
      response.setEncoding('utf8');
      response.on('data', chunk => { text += chunk; });
      response.on('error', reject);
      response.on('end', () => {
        try {
          assert.equal(response.statusCode, 200);
          const result = JSON.parse(text);
          if (result.error) throw Error(JSON.stringify(result.error));
          resolve(result.result);
        } catch (error) { reject(error); }
      });
    });
    req.setTimeout(5000, () => req.destroy(Object.assign(Error('Local RPC timed out'), { code: 'ETIMEDOUT' })));
    req.on('error', reject);
    req.end(body);
  });
  const ready = () => until('isolated RPC', () => rpc('aria2.getVersion').then(() => true, () => false));
  const complete = gid => until('BT completion', async () => {
    const status = await rpc('aria2.tellStatus', gid);
    assert.notEqual(status.status, 'error', JSON.stringify(status));
    return status.status === 'complete';
  }, 90000);
  if (process.argv.includes('--legacy-only')) {
    const legacy = {
      id: randomUUID(), url: infos[0].url, fileName: 'Legacy', nameLocked: true, saveDir: downloads,
      total: infos[0].total, downloaded: 0, status: 'waiting', resumable: true, connections: 80,
      createdAt: Date.now(), finishedAt: null, error: null, mime: null,
      torrent: { ...infos[0], metainfo: [...Buffer.from(infos[0].metainfo, 'base64')] },
    };
    mkdirSync(join(downloads, 'Legacy'));
    writeFileSync(join(downloads, 'Legacy/.ndm-torrent'), infos[0].infoHash);
    writeFileSync(join(downloads, 'Legacy/episode.bin'), Buffer.alloc(infos[0].total, 255));
    write('tasks.json', [legacy]);
    write('rss.json', { feeds: [] });
    startApp();
    await ready();
    await complete(createHash('sha256').update(legacy.id).digest('hex').slice(0, 16));
    const digest = file => createHash('sha256').update(readFileSync(file)).digest('hex');
    assert.equal(digest(join(downloads, 'Legacy/episode.bin')), digest(join(temp, 'seed-0/seed/episode.bin')));
    assert.deepEqual(readdirSync(join(downloads, 'Legacy')).sort(), ['.ndm-torrent', 'episode.bin']);
    console.log('PASS  Existing BT tasks retain their legacy directory and repair corrupt content');
  } else {
    startApp();
    await ready();
    const first = await rpc('aria2.addUri', [`${infos[0].url}&dn=Misleading%20folder`], { dir: 'Magnet' });
    await complete(first);
    assert.deepEqual(readFileSync(join(downloads, 'Magnet/episode.bin')), readFileSync(join(temp, 'seed-0/seed/episode.bin')));
    assert.deepEqual(readdirSync(join(downloads, 'Magnet')), ['episode.bin']);
    console.log('PASS  Magnet metadata restart resolves the actual single filename without an extra folder');
    await until('initial RSS downloads before restarting the application', async () => {
      if (!existsSync(join(downloads, 'Series A/grouped.bin')) || !existsSync(join(downloads, 'flat.bin'))) return false;
      return (await rpc('aria2.getGlobalStat')).numStopped === '3';
    }, 90000);

    const second = await rpc('aria2.addTorrent', infos[1].metainfo, [], { dir: 'Torrent', out: 'Saved.bin', pause: 'true' });
    await stop();
    // Supply a known loopback Peer for the imported torrent before resuming it.
    // Tracker discovery has separate native tests and is outside this layout test.
    const importedDb = new DatabaseSync(join(data, 'state.db'));
    const imported = importedDb.prepare('SELECT payload FROM tasks').all()
      .map(row => JSON.parse(row.payload)).find(task => task.torrent?.infoHash === infos[1].infoHash);
    assert.ok(imported);
    imported.url = infos[1].url;
    imported.status = 'waiting';
    importedDb.prepare('UPDATE tasks SET payload = ? WHERE id = ?').run(JSON.stringify(imported), imported.id);
    importedDb.close();
    startApp();
    await ready();
    await complete(second);
    assert.deepEqual(readFileSync(join(downloads, 'Torrent/Saved.bin')), readFileSync(join(temp, 'seed-1/seed/episode.bin')));
    assert.deepEqual(readdirSync(join(downloads, 'Torrent')), ['Saved.bin']);
    console.log('PASS  Imported single-file torrent honors an explicit filename');

    const multi = await rpc('aria2.addUri', [infos[2].url], { dir: 'Multi' });
    await complete(multi);
    for (const file of infos[2].files) {
      assert.deepEqual(readFileSync(join(downloads, 'Multi', file)), readFileSync(join(temp, 'seed-2/seed', file)));
    }
    assert.deepEqual(readdirSync(join(downloads, 'Multi')), ['pack']);
    assert.deepEqual(readdirSync(join(downloads, 'Multi/pack')).sort(), ['a.bin', 'sub']);
    console.log('PASS  Multi-file magnet keeps its structure with a single task directory');

    await until('RSS subfolder and flat default', async () => {
      if (!existsSync(join(downloads, 'Series A/grouped.bin')) || !existsSync(join(downloads, 'flat.bin'))) return false;
      return (await rpc('aria2.getGlobalStat')).numStopped === '5';
    }, 90000);
    assert.deepEqual(readFileSync(join(downloads, 'Series A/grouped.bin')), payload);
    assert.deepEqual(readFileSync(join(downloads, 'flat.bin')), payload);
    assert.deepEqual(readdirSync(downloads).sort(), ['Magnet', 'Multi', 'Series A', 'Torrent', 'flat.bin', 'keep.txt']);
    assert.equal(flatRequests, 1);
    console.log('PASS  RSS opt-in subfolder uses its fetched title, while existing subscriptions stay flat');
    await stop();

    const db = new DatabaseSync(join(data, 'state.db'));
    const rows = db.prepare('SELECT id, payload FROM tasks').all();
    db.close();
    assert.equal(rows.length, 5);
    const tasks = rows.map(row => JSON.parse(row.payload));
    assert.ok(tasks.every(task => task.status === 'completed'));
    for (const task of tasks.filter(task => task.torrent)) {
      const owner = JSON.parse(readFileSync(join(data, 'bt', task.torrent.outputId, 'output.json'), 'utf8'));
      assert.equal(owner.hash, task.torrent.infoHash);
      assert.equal(toNamespacedPath(realpathSync.native(owner.directory)), toNamespacedPath(realpathSync.native(task.saveDir)));
      assert.ok(!existsSync(join(task.saveDir, '.ndm-torrent')));
      const metadata = join(data, 'bt', task.torrent.outputId, 'metadata');
      if (existsSync(metadata)) assert.deepEqual(readdirSync(metadata), ['.ndm-torrent']);
    }
    // Simulate an interrupted mapped torrent on cold start and force a piece recheck.
    const interrupted = tasks.find(task => task.torrent?.infoHash === infos[0].infoHash);
    interrupted.status = 'waiting';
    interrupted.finishedAt = null;
    interrupted.downloaded = 0;
    writeFileSync(join(downloads, 'Magnet/episode.bin'), Buffer.alloc(infos[0].total, 255));
    const resumeDb = new DatabaseSync(join(data, 'state.db'));
    resumeDb.prepare('UPDATE tasks SET payload = ? WHERE id = ?').run(JSON.stringify(interrupted), interrupted.id);
    resumeDb.close();
    startApp();
    await ready();
    await complete(first);
    assert.deepEqual(readFileSync(join(downloads, 'Magnet/episode.bin')), readFileSync(join(temp, 'seed-0/seed/episode.bin')));
    assert.deepEqual(readdirSync(join(downloads, 'Magnet')), ['episode.bin']);
    console.log('PASS  Cold-start resume reuses ownership and repairs corrupt content without a name change');
    await stop();
    const legacy = structuredClone(interrupted);
    legacy.id = randomUUID();
    legacy.status = 'waiting';
    legacy.fileName = 'Legacy';
    legacy.saveDir = downloads;
    legacy.torrent.metainfo = [...Buffer.from(infos[0].metainfo, 'base64')];
    delete legacy.torrent.outputId;
    mkdirSync(join(downloads, 'Legacy'));
    writeFileSync(join(downloads, 'Legacy/.ndm-torrent'), legacy.torrent.infoHash);
    writeFileSync(join(downloads, 'Legacy/episode.bin'), Buffer.alloc(infos[0].total, 255));
    const legacyProfile = join(temp, 'legacy-profile');
    mkdirSync(legacyProfile);
    writeFileSync(join(legacyProfile, 'settings.json'), readFileSync(join(data, 'settings.json')));
    writeFileSync(join(legacyProfile, 'aria2.json'), JSON.stringify({ enabled: true, port, secret }));
    writeFileSync(join(legacyProfile, 'tasks.json'), JSON.stringify([legacy]));
    startApp(legacyProfile);
    await ready();
    await complete(createHash('sha256').update(legacy.id).digest('hex').slice(0, 16));
    assert.equal(statSync(join(downloads, 'Legacy/episode.bin')).size, infos[0].total);
    const digest = file => createHash('sha256').update(readFileSync(file)).digest('hex');
    await until('legacy content repair', () => digest(join(downloads, 'Legacy/episode.bin')) === digest(join(temp, 'seed-0/seed/episode.bin')), 10000);
    assert.deepEqual(readdirSync(join(downloads, 'Legacy')).sort(), ['.ndm-torrent', 'episode.bin']);
    console.log('PASS  Existing BT tasks retain their legacy directory and ownership marker when resumed');
  }
} catch (error) {
  console.error(error);
  if (existsSync(join(data, 'state.db'))) {
    const db = new DatabaseSync(join(data, 'state.db'), { readOnly: true });
    console.error(db.prepare('SELECT payload FROM tasks').all().map(row => {
      const task = JSON.parse(row.payload);
      return { name: task.fileName, status: task.status, error: task.error };
    }));
    db.close();
  }
  throw error;
} finally {
  await stop();
  for (const seed of seeders) {
    if (seed.exitCode === null) {
      const done = once(seed, 'exit');
      seed.stdin.end();
      let timer;
      await Promise.race([done, new Promise(resolve => {
        timer = setTimeout(() => { seed.kill(); resolve(); }, 5000);
      })]);
      clearTimeout(timer);
      if (seed.exitCode === null) await done;
    }
  }
  await new Promise(resolve => {
    server.close(resolve);
    server.closeAllConnections();
  });
  const target = realpathSync.native(temp);
  assert.equal(dirname(target), realpathSync.native(tmpdir()));
  assert.match(basename(target), /^ndm-output-[\w-]+$/);
  await delay(1500);
  await rm(target, { recursive: true, force: true, maxRetries: 15, retryDelay: 200 });
}
