// NDM 匿名用户数统计：只接收设备标识的加盐哈希，不保存 IP、UA 等任何其他内容

const DAY = 86_400_000;
const MAX_BODY = 128;
/** 只出现过一天的 ID（多为伪造或误报）保留多久 */
const KEEP_SINGLE_DAYS = 30;

export const dayOf = (ms) => Math.floor(ms / DAY);

const reply = (status) => new Response(null, { status });

/** 边读边计数，不信任 Content-Length */
async function readBody(request) {
  const reader = request.body?.getReader();
  if (!reader) return null;
  const decoder = new TextDecoder();
  let text = "";
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return text + decoder.decode();
    size += value.byteLength;
    if (size > MAX_BODY) {
      await reader.cancel();
      return null;
    }
    text += decoder.decode(value, { stream: true });
  }
}

export async function handle(request, env, now) {
  if (new URL(request.url).pathname !== "/v1/active") return reply(404);
  if (request.method !== "POST") return reply(405);

  // IP 仅用于即时限流，不写入数据库
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const { success } = await env.LIMITER.limit({ key: ip });
  if (!success) return reply(429);

  let id;
  try {
    id = JSON.parse(await readBody(request))?.id;
  } catch {
    return reply(400);
  }
  if (typeof id !== "string" || !/^[0-9a-f]{64}$/.test(id)) return reply(400);

  const day = dayOf(now);
  await env.DB.prepare(
    `INSERT INTO users(id, first_day, last_day, days) VALUES (?1, ?2, ?2, 1)
     ON CONFLICT(id) DO UPDATE SET last_day = excluded.last_day, days = days + 1
     WHERE excluded.last_day > last_day`,
  ).bind(id, day).run();
  return reply(204);
}

/** 每日汇总前一天的人数；只有在至少两个不同日期出现过的 ID 才算用户 */
export async function summarize(env, now) {
  const today = dayOf(now);
  await env.DB.prepare(
    `INSERT OR REPLACE INTO daily(day, dau, wau, mau, total)
     SELECT ?1,
       COALESCE(SUM(last_day >= ?1), 0),
       COALESCE(SUM(last_day > ?1 - 7), 0),
       COALESCE(SUM(last_day > ?1 - 30), 0),
       COUNT(*)
     FROM users WHERE days >= 2`,
  ).bind(today - 1).run();
  await env.DB.prepare("DELETE FROM users WHERE days = 1 AND last_day < ?1").bind(today - KEEP_SINGLE_DAYS).run();
}

export default {
  async fetch(request, env) {
    try {
      return await handle(request, env, Date.now());
    } catch {
      return reply(503);
    }
  },
  scheduled(event, env, ctx) {
    ctx.waitUntil(summarize(env, event.scheduledTime));
  },
};
