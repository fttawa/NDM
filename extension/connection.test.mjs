import test from "node:test";
import assert from "node:assert/strict";
import { createConnection } from "./connection.js";
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";

test("a running NDM is reused and disabled wake does not launch", async () => {
  let calls = 0;
  const options = { ping: async () => ({ token: "active" }), launch: async () => { calls++; }, enabled: async () => true };
  assert.equal((await createConnection(options)()).token, "active");
  assert.equal(await createConnection({ ...options, ping: async () => null, enabled: async () => false })(), null);
  assert.equal(calls, 0);
});

test("simultaneous downloads share one launch and wait for the bridge", async () => {
  let calls = 0, clock = 0, active = false;
  const ensure = createConnection({
    ping: async () => active ? { token: "ready" } : null,
    launch: async () => { calls++; return { ok: true }; }, enabled: async () => true,
    now: () => clock, wait: async ms => { clock += ms; active = true; },
  });
  const results = await Promise.all(Array.from({ length: 10 }, () => ensure()));
  assert.equal(calls, 1);
  assert.ok(results.every(result => result.token === "ready"));
});

test("missing host, timeout, disabled bridge and cooldown always return control", async () => {
  let clock = 0, calls = 0;
  const options = { ping: async () => null, enabled: async () => true, now: () => clock, wait: async ms => { clock += ms; }, timeout: 1000 };
  const ensure = createConnection({ ...options, launch: async () => { calls++; throw Error("Host not installed"); } });
  assert.equal(await ensure(), null);assert.equal(await ensure(), null);assert.equal(calls, 1);
  clock += 15001;assert.equal(await ensure(), null);assert.equal(calls, 2);
  assert.equal(await createConnection({ ...options, launch: async () => ({ ok: true }) })(), null);
  assert.equal(await createConnection({ ...options, timeout: 15, launch: () => new Promise(() => {}) })(), null);
});

test("installed host permits exactly the stable extension identity", () => {
  const manifest = JSON.parse(readFileSync(new URL("./manifest.json", import.meta.url)));
  const host = JSON.parse(readFileSync(new URL("../src-tauri/windows/com.ndm.launcher.json", import.meta.url)));
  const id = [...createHash("sha256").update(Buffer.from(manifest.key, "base64")).digest("hex").slice(0, 32)].map(c => String.fromCharCode(97 + parseInt(c, 16))).join("");
  assert.deepEqual(host.allowed_origins, [`chrome-extension://${id}/`]);
  assert.ok(manifest.permissions.includes("nativeMessaging"));
  assert.equal(host.path, "ndm.exe");
});
