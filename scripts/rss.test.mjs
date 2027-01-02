import assert from 'node:assert/strict';
import test from 'node:test';
import {
  deleteSubscription,
  filterItems,
  pendingSelection,
  readItemFilter,
  remainingSelection,
  saveItemFilter,
  selectedVisibleKeys,
} from '../src/lib/rss.ts';

const feed = { id: 'test', name: 'Our feed', url: 'https://example.com/feed' };

test('RSS deletion waits for the desktop dialog, including cancellation', async () => {
  const removed = [];
  for (const choice of [false, true]) {
    const dialog = Promise.withResolvers();
    const pending = deleteSubscription(feed, async id => removed.push(id), text => {
      assert.ok(text.includes(feed.name));
      assert.ok(text.includes('去重记录'));
      return dialog.promise;
    });
    await Promise.resolve();
    assert.deepEqual(removed, []);
    dialog.resolve(choice);
    await pending;
    assert.deepEqual(removed, choice ? [feed.id] : []);
  }
});

test('RSS deletion fails closed on dialog errors and accepts synchronous confirmations', async () => {
  const removed = [];
  const remove = async id => removed.push(id);
  await assert.rejects(deleteSubscription(feed, remove, async () => { throw Error('dialog error'); }), /dialog error/);
  for (const result of [false, undefined, 'Cancel']) await deleteSubscription(feed, remove, () => result);
  assert.deepEqual(removed, []);
  await deleteSubscription({ ...feed, name: '' }, remove, text => text.includes(feed.url));
  assert.deepEqual(removed, [feed.id]);
  await assert.rejects(deleteSubscription(feed, async () => { throw Error('save failed'); }, () => true), /save failed/);
});

test('select all skips unavailable links and preserves explicit re-downloads', () => {
  const items = [
    { key: 'new', link: '/one', downloaded: false },
    { key: 'old', link: '/two', downloaded: true },
    { key: 'notes', link: null, downloaded: false },
  ];
  const fresh = pendingSelection(items, new Set());
  assert.deepEqual([...fresh.toggle()], ['new']);
  const mixed = pendingSelection(items, new Set(['old'])).toggle();
  assert.deepEqual([...mixed], ['old', 'new']);
  const all = pendingSelection(items, mixed);
  assert.ok(all.allChecked);
  assert.deepEqual([...all.toggle()], ['old']);
  assert.ok(pendingSelection(items.slice(1), mixed).disabled);
});

test('manual retry clears only successful submitted keys', () => {
  const checked = new Set(['old', 'new']);
  const failed = new Map([['old', 'busy']]);
  assert.deepEqual([...remainingSelection(checked, ['old'], new Map())], ['new']);
  assert.deepEqual([...remainingSelection(checked, ['old', 'new'], failed)], ['old']);
  assert.deepEqual([...checked], ['old', 'new']);
});

test('matched filter narrows visible items and scopes select-all and downloads', () => {
  const items = [
    { key: 'm1', link: '/m1', downloaded: false, matched: true },
    { key: 'm2', link: '/m2', downloaded: true, matched: true },
    { key: 'u1', link: '/u1', downloaded: false, matched: false },
  ];
  const visible = filterItems(items, 'matched');
  assert.deepEqual(visible.map((i) => i.key), ['m1', 'm2']);
  assert.deepEqual(filterItems(items, 'all').map((i) => i.key), ['m1', 'm2', 'u1']);

  // 全选未添加仅勾选当前筛选结果中未下载的条目，且不影响隐藏条目。
  const checked = pendingSelection(visible, new Set(['u1'])).toggle();
  assert.deepEqual([...checked], ['u1', 'm1']);
  // 下载提交仅包含当前可见的已勾选项，避免误下载被隐藏的条目。
  assert.deepEqual(selectedVisibleKeys(visible, checked), ['m1']);
  assert.deepEqual(selectedVisibleKeys(items, checked), ['m1', 'u1']);
});

test('item filter preference persists safely with fallback', () => {
  const store = new Map();
  const storage = {
    getItem: (key) => store.get(key) ?? null,
    setItem: (key, value) => store.set(key, value),
  };
  assert.equal(readItemFilter(storage), 'all');
  saveItemFilter('matched', storage);
  assert.equal(readItemFilter(storage), 'matched');
  saveItemFilter('all', storage);
  assert.equal(readItemFilter(storage), 'all');
  store.set('ndm.rss.itemFilter', 'invalid');
  assert.equal(readItemFilter(storage), 'all');
  assert.equal(readItemFilter({ getItem() { throw Error('denied'); } }), 'all');
  assert.doesNotThrow(() => saveItemFilter('matched', { setItem() { throw Error('quota'); } }));
});

test('selection is rechecked when rules hide an item or its download link disappears', () => {
  const checked = new Set(['episode', 'notes']);
  const updated = [
    { key: 'episode', link: '/episode', matched: false },
    { key: 'notes', link: null, matched: true },
  ];
  assert.deepEqual(selectedVisibleKeys(filterItems(updated, 'matched'), checked), []);
  assert.deepEqual(selectedVisibleKeys(filterItems(updated, 'all'), checked), ['episode']);
  assert.deepEqual([...checked], ['episode', 'notes']);
});
