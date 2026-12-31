import assert from 'node:assert/strict';
import test from 'node:test';
import { deleteSubscription, pendingSelection, remainingSelection, visibleRssItems, visibleSelection } from '../src/lib/rss.ts';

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

test('matched view limits select-all and submission, including explicit retries and changed rules', () => {
  const items = [
    { key: 'new', link: '/one', downloaded: false, matched: true },
    { key: 'old', link: '/two', downloaded: true, matched: true },
    { key: 'other', link: '/three', downloaded: false, matched: false },
    { key: 'notes', link: null, downloaded: false, matched: true },
  ];
  const visible = visibleRssItems(items, true);
  const checked = visibleSelection(visible, new Set(['old', 'other']));
  const all = pendingSelection(visible, checked).toggle();
  assert.deepEqual([...all], ['old', 'new']);
  assert.deepEqual([...visibleSelection(visibleRssItems(items, false), all)], ['new', 'old']);
  const changed = items.map((item) => ({ ...item, matched: item.key === 'other' }));
  assert.deepEqual([...visibleSelection(visibleRssItems(changed, true), all)], []);
  assert.ok(pendingSelection(visibleRssItems(items, true).slice(1), new Set()).disabled);
});
