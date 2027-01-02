import assert from 'node:assert/strict';
import test from 'node:test';
import { DEFAULT_PROGRESS_REFRESH_MS, progressRefreshMs, sampleProgress } from '../src/lib/progress.ts';

function fakeClock() {
  let now = 0;
  let next = 0;
  const timers = new Map();
  return {
    setInterval(callback, interval) {
      const id = ++next;
      timers.set(id, { callback, interval, at: now + interval });
      return id;
    },
    clearInterval(id) { timers.delete(id); },
    advance(ms) {
      const end = now + ms;
      while (true) {
        const due = [...timers.values()].filter((timer) => timer.at <= end).sort((a, b) => a.at - b.at)[0];
        if (!due) break;
        now = due.at;
        due.at += due.interval;
        due.callback();
      }
      now = end;
    },
    get size() { return timers.size; },
  };
}

test('refresh preference accepts the three choices and safely defaults', () => {
  assert.equal(DEFAULT_PROGRESS_REFRESH_MS, 500);
  for (const value of [500, 1000, 2000]) assert.equal(progressRefreshMs(value), value);
  for (const value of [undefined, null, 0, 250, -500, 10000, NaN, '1000']) {
    assert.equal(progressRefreshMs(value), 500);
  }
});

test('each interval samples the latest value without restarting for incoming progress', () => {
  for (const interval of [500, 1000, 2000]) {
    const clock = fakeClock();
    let value = 0;
    const writes = [];
    const stop = sampleProgress(() => String(value), (text) => writes.push(text), interval, clock);
    assert.deepEqual(writes, ['0']);
    for (let elapsed = 100; elapsed < interval; elapsed += 100) {
      value++;
      clock.advance(100);
      assert.deepEqual(writes, ['0']);
    }
    value = 42;
    clock.advance(100);
    assert.deepEqual(writes, ['0', '42']);
    clock.advance(interval * 2);
    assert.deepEqual(writes, ['0', '42'], 'unchanged formatted values are not written again');
    stop();
    value = 99;
    clock.advance(interval * 2);
    assert.deepEqual(writes, ['0', '42']);
    assert.equal(clock.size, 0);
  }
});

test('changing the setting replaces the timer and cleanup stops writes', () => {
  const clock = fakeClock();
  let value = '1 KB';
  const writes = [];
  let stop = sampleProgress(() => value, (text) => writes.push(text), 2000, clock);
  value = '2 KB';
  clock.advance(1000);
  assert.deepEqual(writes, ['1 KB']);
  stop();
  stop = sampleProgress(() => value, (text) => writes.push(text), 500, clock);
  assert.equal(clock.size, 1);
  assert.deepEqual(writes, ['1 KB', '2 KB']);
  value = '3 KB';
  clock.advance(500);
  assert.deepEqual(writes, ['1 KB', '2 KB', '3 KB']);
  stop();
  assert.equal(clock.size, 0);
});
