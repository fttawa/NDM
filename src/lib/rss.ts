import type { RssFeed, RssItem } from "./api";

export function visibleRssItems(items: RssItem[], onlyMatched: boolean) {
  return onlyMatched ? items.filter((item) => item.matched) : items;
}

// 下载时也按当前列表限制勾选，切换筛选或修改规则后不会提交隐藏条目。
export function visibleSelection(items: RssItem[], checked: Set<string>) {
  return new Set(items.filter((item) => item.link && checked.has(item.key)).map((item) => item.key));
}

// 浏览器的确认框同步返回，Tauri 的对话框插件返回 Promise。只接受明确的确认。
export async function deleteSubscription(
  feed: Pick<RssFeed, "id" | "name" | "url">,
  remove: (id: string) => Promise<void>,
  confirm: (message: string) => boolean | Promise<boolean> = (message) => window.confirm(message),
) {
  const confirmed = await confirm(`删除订阅「${feed.name || feed.url}」？\n\n将同时清除该订阅的去重记录。已有下载任务和本地文件会保留。`);
  if (confirmed === true) await remove(feed.id);
}

// 全选只切换未添加的条目，保留用户主动勾选的历史条目。
export function pendingSelection(items: RssItem[], checked: Set<string>) {
  const pending = items.filter((i) => i.link && !i.downloaded);
  const allChecked = pending.length > 0 && pending.every((i) => checked.has(i.key));
  return {
    disabled: pending.length === 0,
    allChecked,
    toggle() {
      const next = new Set(checked);
      for (const item of pending) {
        if (allChecked) next.delete(item.key);
        else next.add(item.key);
      }
      return next;
    },
  };
}

// 单条重下不影响其他勾选，批量下载部分失败时可以直接重试失败项。
export function remainingSelection(checked: Set<string>, submitted: string[], failures: Map<string, string>) {
  const next = new Set(checked);
  for (const key of submitted) if (!failures.has(key)) next.delete(key);
  return next;
}
