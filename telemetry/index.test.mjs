// node --test telemetry/index.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { handle, summarize } from "./src/index.js";

const DAY = 86_400_000;
const ID = "a".repeat(64);

function setup(allowed = true) {
  const db = new DatabaseSync(":memory:");
  db.exec(readFileSync(new URL("./schema.sql", import.meta.url), "utf8"));
  const DB = { prepare: (sql) => ({ bind: (...args) => ({ run: async () => db.prepare(sql).run(...args) }) }) };
  return { db, env: { DB, LIMITER: { limit: async () => ({ success: allowed }) } } };
}
const post = (body, path = "/v1/active") => new Request(`https://x.test${path}`, { method: "POST", body });
const ping = (env, id, day) => handle(post(JSON.stringify({ id })), env, day * DAY);

test("同一 ID 重复上报只算一人，同一天只计一次", async () => {
  const { db, env } = setup();
  for (const day of [100, 100, 101, 100]) assert.equal((await ping(env, ID, day)).status, 204);
  assert.deepEqual({ ...db.prepare("SELECT * FROM users").get() }, { id: ID, first_day: 100, last_day: 101, days: 2 });
  assert.equal(db.prepare("SELECT COUNT(*) n FROM users").get().n, 1);
});

test("拒绝无效请求且不写入", async () => {
  const { db, env } = setup();
  for (const body of ["", "null", "[]", "x", "{}", '{"id":1}', JSON.stringify({ id: "A".repeat(64) }), JSON.stringify({ id: ID + "a" }), JSON.stringify({ id: ID, pad: "x".repeat(500) })]) {
    assert.equal((await handle(post(body), env, DAY)).status, 400, body.slice(0, 30));
  }
  assert.equal((await handle(post("{}", "/"), env, DAY)).status, 404);
  assert.equal((await handle(new Request("https://x.test/v1/active"), env, DAY)).status, 405);
  assert.equal((await ping(setup(false).env, ID, 1)).status, 429);
  assert.equal(db.prepare("SELECT COUNT(*) n FROM users").get().n, 0);
});

test("汇总只计至少两天出现的 ID，并清理过期的单日 ID", async () => {
  const { db, env } = setup();
  const id = (c) => c.repeat(64);
  for (const [c, days] of [["a", [98, 99]], ["b", [90, 94]], ["c", [99]], ["d", [60, 61]], ["e", [50]]])
    for (const d of days) await ping(env, id(c), d);
  await summarize(env, 100 * DAY);
  assert.deepEqual({ ...db.prepare("SELECT * FROM daily").get() }, { day: 99, dau: 1, wau: 2, mau: 2, total: 3 });
  assert.deepEqual(db.prepare("SELECT id FROM users ORDER BY id").all().map((r) => r.id[0]), ["a", "b", "c", "d"]);
});
