import type { RssFeed, RssItem } from "./api";

export type RssItemFilter = "all" | "matched";

const ITEM_FILTER_KEY = "ndm.rss.itemFilter";

export function readItemFilter(storage: Pick<Storage, "getItem"> | null = defaultStorage()): RssItemFilter {
  try {
    return storage?.getItem(ITEM_FILTER_KEY) === "matched" ? "matched" : "all";
  } catch {
    return "all";
  }
}

export function saveItemFilter(filter: RssItemFilter, storage: Pick<Storage, "setItem"> | null = defaultStorage()) {
  try {
    storage?.setItem(ITEM_FILTER_KEY, filter);
  } catch {
    // 忽略受限环境下的存储失败。
  }
}

function defaultStorage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

export function filterItems(items: RssItem[], filter: RssItemFilter): RssItem[] {
  return filter === "matched" ? items.filter((i) => i.matched) : items;
}

// 下载提交与计数只作用于当前筛选后可见的条目，避免误下载被隐藏的勾选项。
export function selectedVisibleKeys(visibleItems: RssItem[], checked: Set<string>): string[] {
  return visibleItems.filter((i) => i.link && checked.has(i.key)).map((i) => i.key);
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
