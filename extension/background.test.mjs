import test from "node:test";
import assert from "node:assert/strict";

const event = () => {
  const listeners = [];
  return { addListener: fn => listeners.push(fn), emit: (...args) => listeners.map(fn => fn(...args)) };
};
const settle = async () => { for (let i = 0; i < 25; i++) await new Promise(resolve => setImmediate(resolve)); };

test("download interception wakes before transfer, falls back without cancelling and passive checks never wake", async () => {
  const oldChrome = globalThis.chrome, oldFetch = globalThis.fetch;
  try {
    for (const scenario of ["awake", "wake", "missing", "disabled", "excluded", "send-failed"]) {
      let online = scenario === "awake" || scenario === "send-failed";
      const launches = [], cancelled = [], sent = [], fallback = [];
      globalThis.chrome = {
        runtime: { id: "extension", onInstalled: event(), onStartup: event(), onMessage: event(), sendNativeMessage: async (...args) => {
          launches.push(args);if (scenario === "missing") throw Error("Missing host");online = true;return { ok: true };
        } },
        storage: { local: { get: async defaults => defaults }, sync: { get: async defaults => ({ ...defaults, launchOnDownload: scenario !== "disabled", excludeSites: scenario === "excluded" ? "files.test" : "" }) }, session: { get: async () => ({}), set: async () => {}, remove: async () => {} }, onChanged: event() },
        downloads: { onDeterminingFilename: event(), cancel: async id => cancelled.push(id), erase: async () => {}, download: async item => fallback.push(item) },
        cookies: { getAll: async () => [] }, action: { setBadgeText: async () => {}, setBadgeBackgroundColor: async () => {} },
        alarms: { create: () => {}, onAlarm: event() }, contextMenus: { create: () => {}, onClicked: event() },
        tabs: { onRemoved: event() }, webRequest: { onBeforeRequest: event(), onHeadersReceived: event(), onCompleted: event(), onErrorOccurred: event() },
      };
      globalThis.fetch = async (url, options) => {
        if (url.endsWith("/ping")) { if (!online) throw Error("Offline");return { ok: true, json: async () => ({ token: "token" }) }; }
        sent.push(JSON.parse(options.body));return { ok: scenario !== "send-failed", status: 500, json: async () => ({ error: "Failed" }) };
      };
      await import(`./background.js?test=${scenario}`);await settle();
      chrome.alarms.onAlarm.emit({ name: "ndm-ping" });chrome.runtime.onStartup.emit();await settle();assert.equal(launches.length, 0);
      let suggested = 0;
      const item = { id: 42, url: "https://files.test/package.zip", filename: "package.zip", totalBytes: 1024 };
      assert.deepEqual(chrome.downloads.onDeterminingFilename.emit(item, () => suggested++), [true]);await settle();
      const success = scenario === "awake" || scenario === "wake";
      assert.equal(suggested, success ? 0 : 1, scenario);
      assert.deepEqual(cancelled, success ? [42] : [], scenario);
      assert.equal(sent.length, success || scenario === "send-failed" ? 1 : 0, scenario);
      assert.equal(launches.length, scenario === "wake" || scenario === "missing" ? 1 : 0, scenario);
      if (scenario === "wake") assert.deepEqual(launches[0], ["com.ndm.launcher", { type: "launch" }]);
      if (["missing", "disabled", "send-failed"].includes(scenario)) {
        await Promise.all(chrome.contextMenus.onClicked.emit({ linkUrl: item.url, pageUrl: "https://page.test" }, {}));
        assert.equal(fallback.length, 1, "context-menu download falls back too");
        const launchCount = launches.length, transferCount = sent.length;
        let fallbackSuggested = 0;
        chrome.downloads.onDeterminingFilename.emit({ ...item, id: 43 }, () => fallbackSuggested++);
        await settle();
        assert.equal(fallbackSuggested, 1, "fallback is not intercepted a second time");
        assert.equal(launches.length, launchCount);
        assert.equal(sent.length, transferCount);
      }
    }
  } finally { globalThis.chrome = oldChrome;globalThis.fetch = oldFetch; }
});
