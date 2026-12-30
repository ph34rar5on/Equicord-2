import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { addChannelToolbarButton } from "@api/HeaderBar";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openChannel, openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const nativeTabs = equicord.native.hasNativeChannelTabs?.() === true;
const LEGACY_BOOKMARKS_KEY = "ChannelTabs_bookmarks";
const UNREAD_FALLBACKS_KEY = "ChannelTabs_unreadFallbacks_v1";

const SPECIAL_PAGES: Record<string, { name: string; route: string; }> = {
    "__quests__": { name: "Quests", route: "/quest-home" },
    "__message-requests__": { name: "Message Requests", route: "/message-requests" },
    "__friends__": { name: "Friends", route: "/channels/@me" },
    "__shop__": { name: "Shop", route: "/shop" },
    "__library__": { name: "Library", route: "/library" },
    "__discovery__": { name: "Discovery", route: "/discovery" },
    "__nitro__": { name: "Nitro", route: "/store" },
    "__icymi__": { name: "ICYMI", route: "/icymi" },
    "__activity__": { name: "Activity", route: "/channels/@me/activity" },
};

interface BookmarkEntry {
    channelId: string;
    guildId: string | null;
    name: string;
}

interface BookmarkFolderEntry {
    name: string;
    iconColor: string;
    iconName?: string;
    bookmarks: BookmarkEntry[];
}

type BookmarkItem = BookmarkEntry | BookmarkFolderEntry;

interface ChannelUnreadState {
    channelId: string;
    latest?: string;
    acked?: string;
    hasUnread: boolean;
    mentionCount: number;
    unreadCount: number;
}

interface ReadEntry {
    id: string;
    read_state_type?: number;
    last_message_id?: string;
    last_acked_id?: string;
    mention_count?: number;
}

function newer(id: string, previous: string) {
    return id.length > previous.length || (id.length === previous.length && id > previous);
}

const unreadStates = new Map<string, ChannelUnreadState>();
let unreadFallbacks: Record<string, Record<string, number>> = {};
const expandedFolders = new Set<number>();
let runId = 0;
let loadedAccount: string | undefined;
let removeBookmarks: (() => void) | undefined;
let manager: Equicord.CustomModalHandle | undefined;

function isBookmarkFolder(item: BookmarkItem): item is BookmarkFolderEntry {
    return item != null && typeof item === "object" && "bookmarks" in item && Array.isArray((item as BookmarkFolderEntry).bookmarks);
}

function accountKey(): string {
    return String(UserStore.getCurrentUser()?.id ?? "default");
}

function getBookmarks(): BookmarkItem[] {
    const all = settings.store.bookmarks;
    const list = all && typeof all === "object" ? all[accountKey()] : undefined;
    return Array.isArray(list) ? list : [];
}

function getNotificationBadge(channelIds: string[]): { text: string | null; hasMention: boolean; } {
    let mentionCount = 0;
    let unreadCount = 0;
    let fallbackCount = 0;
    const fallbackMap = unreadFallbacks[accountKey()] ?? {};
    const useFallback = Boolean(settings.store.persistUnreadCountFallback);

    for (const cid of channelIds) {
        const state = unreadStates.get(cid);
        if (!state) continue;
        mentionCount += state.mentionCount;
        unreadCount += state.unreadCount;
        if (state.unreadCount === 0 && useFallback && state.hasUnread) {
            fallbackCount += Math.max(fallbackMap[cid] ?? 0, 1);
        }
    }

    if (mentionCount > 0) return { text: `@${mentionCount}`, hasMention: true };
    const total = unreadCount + fallbackCount;
    if (total === 0) return { text: null, hasMention: false };
    return { text: fallbackCount > 0 ? `${total}+` : String(total), hasMention: false };
}

function persistUnreadFallbacks(): void {
    if (!settings.store.persistUnreadCountFallback) return;
    const key = accountKey();
    const next: Record<string, number> = { ...(unreadFallbacks[key] ?? {}) };
    let changed = false;
    for (const [cid, state] of unreadStates) {
        if (state.unreadCount > 0 && next[cid] !== state.unreadCount) {
            next[cid] = state.unreadCount;
            changed = true;
        } else if (!state.hasUnread && cid in next) {
            delete next[cid];
            changed = true;
        }
    }
    if (!changed) return;
    unreadFallbacks[key] = next;
    void DataStore.set(UNREAD_FALLBACKS_KEY, unreadFallbacks).catch(() => {});
}

const settings = definePluginSettings({
    tabSet: {
        type: OptionType.COMPONENT,
        description: "Bookmarks",
        render() {
            if (!nativeTabs) return { type: "text", text: "Discord tabs unavailable. Restart after enabling ChannelTabs.", color: "muted" };
            return renderBookmarkRow() ?? { type: "text", text: "No bookmarks", color: "muted" };
        },
        onAction(action) {
            handleBookmarkAction(action);
        },
    },
    bookmarks: {
        type: OptionType.CUSTOM,
        description: "Saved bookmarks per account",
        default: {} as Record<string, BookmarkItem[]>,
        hidden: true,
    },
    showBookmarkBar: { description: "", type: OptionType.BOOLEAN, default: true },
    bookmarkNotificationDot: { description: "Show notification dot for bookmarks", type: OptionType.BOOLEAN, default: true },
    persistUnreadCountFallback: { description: "Persist unread badge fallbacks across reloads for bookmarks", type: OptionType.BOOLEAN, default: true, restartNeeded: false },
});

function renderBookmarkRow(inline = false): Equicord.UiNode | null {
    if (inline && !settings.store.showBookmarkBar) return null;
    const bookmarks = getBookmarks();
    const showDots = Boolean(settings.store.bookmarkNotificationDot);
    const items: Equicord.UiNode[] = [];

    if (inline) {
        const current = SelectedChannelStore.getChannelId();
        const saved = !!current && !!findBookmarkByChannelId(current);
        items.push({
            type: "button",
            id: "bookmark-current",
            label: "",
            tooltip: saved ? "Remove Bookmark" : "Bookmark Channel",
            icon: "icons/Star.svg",
            active: saved,
            action: "bookmark",
            size: "small",
        });
    }

    bookmarks.forEach((item, index) => {
        if (inline && items.length > 3) return;
        if (!isBookmarkFolder(item)) {
            const badge = showDots ? getNotificationBadge([item.channelId]) : { text: null, hasMention: false };
            items.push({
                type: "button",
                id: `bm-${index}-${item.channelId}`,
                icon: "icons/Star.svg",
                label: badge.text ? `${item.name} [${badge.text}]` : item.name,
                color: badge.hasMention ? "danger" : "default",
                action: `visitbm:${item.channelId}`,
                variant: "secondary",
                size: "small",
            });
            return;
        }

        const isOpen = expandedFolders.has(index);
        const folderBadge = showDots
            ? getNotificationBadge(item.bookmarks.map(b => b.channelId))
            : { text: null, hasMention: false };

        items.push({
            type: "button",
            id: `bm-folder-${index}`,
            icon: "icons/Folder.svg",
            label: `${isOpen ? "▾ " : "▸ "}${item.name}${folderBadge.text ? ` [${folderBadge.text}]` : ""}`,
            color: folderBadge.hasMention ? "danger" : "brand",
            active: isOpen,
            action: `togglefolder:${index}`,
            variant: isOpen ? "primary" : "secondary",
            size: "small",
        });

        if (isOpen) {
            item.bookmarks.forEach((child, childIdx) => {
                if (inline && items.length > 3) return;
                const badge = showDots ? getNotificationBadge([child.channelId]) : { text: null, hasMention: false };
                items.push({
                    type: "button",
                    id: `bm-folder-${index}-${childIdx}-${child.channelId}`,
                    icon: "icons/Star.svg",
                    label: badge.text ? `${child.name} [${badge.text}]` : child.name,
                    color: badge.hasMention ? "danger" : "default",
                    action: `visitbm:${child.channelId}`,
                    variant: "secondary",
                    size: "small",
                });
            });
        }
    });

    if (items.length === 0) return null;
    if (inline && items.length > 3) {
        items.splice(3, items.length, { type: "button", id: "more-bookmarks", label: "…", action: "manage", size: "small" });
    }
    return { type: "row", gap: 4, wrap: !inline, children: items };
}

function findBookmarkByChannelId(channelId: string): BookmarkEntry | undefined {
    for (const item of getBookmarks()) {
        if (!isBookmarkFolder(item)) {
            if (item.channelId === channelId) return item;
        } else {
            const match = item.bookmarks.find(b => b.channelId === channelId);
            if (match) return match;
        }
    }
    return undefined;
}

function toggleBookmark(channelId: string) {
    const entries = getBookmarks();
    const exists = findBookmarkByChannelId(channelId);
    const next: BookmarkItem[] = [];
    for (const item of entries) {
        if (isBookmarkFolder(item)) next.push({ ...item, bookmarks: item.bookmarks.filter(b => b.channelId !== channelId) });
        else if (item.channelId !== channelId) next.push(item);
    }
    if (!exists) {
        const channel = ChannelStore.getChannel(channelId);
        let name = "Bookmark";
        if (channelId.startsWith("__")) name = SPECIAL_PAGES[channelId]?.name ?? "Special Page";
        else if (channel?.name) name = `#${channel.name}`;
        else if (channel?.recipients || channel?.recipient_ids) {
            const recipient = channel.recipients?.[0] ?? channel.recipient_ids?.[0];
            const id = typeof recipient === "string" ? recipient : recipient?.id;
            name = (id && UserStore.getUser(id)?.username) || recipient?.username || "Unknown User";
        }
        next.push({ channelId, guildId: channel?.guild_id ?? null, name });
    }
    settings.store.bookmarks = { ...settings.store.bookmarks, [accountKey()]: next };
}

function handleBookmarkAction(action: string): void {
    if (action === "manage") {
        const body = renderBookmarkRow();
        if (!body) return;
        manager = openModal({
            title: "Bookmarks",
            body,
            onAction(action) {
                handleBookmarkAction(action);
                const next = action.startsWith("visitbm:") ? null : renderBookmarkRow();
                if (next) manager?.update({ body: next });
                else manager?.close();
            },
            onClose() { manager = undefined; },
        });
    } else if (action === "bookmark") {
        const id = SelectedChannelStore.getChannelId();
        if (id) toggleBookmark(id);
    } else if (action.startsWith("togglefolder:")) {
        const idx = Number(action.slice(13));
        if (Number.isInteger(idx) && idx >= 0) {
            if (expandedFolders.has(idx)) expandedFolders.delete(idx);
            else expandedFolders.add(idx);
        }
    } else if (action.startsWith("visitbm:")) {
        const bookmark = findBookmarkByChannelId(action.slice(8));
        if (!bookmark) return;
        const { channelId, guildId } = bookmark;
        const special = SPECIAL_PAGES[channelId];
        if (!special && openChannel?.(channelId, guildId)) return;
        if (!openExternal) {
            showToast?.("Opening a Discord link is unavailable on this build.", "warning");
            return;
        }
        const route = special?.route ?? `/channels/${guildId ?? "@me"}/${channelId}`;
        openExternal(`discord://-${route}`);
    }
}

const contextMenuPatch: NavContextMenuPatchCallback = (children, { channelId }) => {
    if (!channelId) return;
    const bookmark: Equicord.ContextMenuRow = {
        id: "bookmark-channel",
        label: findBookmarkByChannelId(channelId) ? "Remove Bookmark" : "Bookmark Channel",
        icon: "icons/Star.svg",
        onClick: () => toggleBookmark(channelId),
    };
    const group = findGroupChildrenByChildId("channel-copy-link", children);
    if (group) {
        group.push(bookmark);
    } else {
        children.splice(-1, 0, [bookmark]);
    }
};

async function hydrateFromStorage(expectedRun: number): Promise<void> {
    const legacyBookmarks = await DataStore.get<Record<string, BookmarkItem[]>>(LEGACY_BOOKMARKS_KEY).catch(() => undefined);
    if (expectedRun !== runId) return;
    if (legacyBookmarks && typeof legacyBookmarks === "object" && Object.keys(settings.store.bookmarks ?? {}).length === 0) {
        settings.store.bookmarks = legacyBookmarks;
    }

    if (settings.store.persistUnreadCountFallback) {
        const savedFallbacks = await DataStore.get<Record<string, Record<string, number>>>(UNREAD_FALLBACKS_KEY).catch(() => undefined);
        if (expectedRun !== runId) return;
        if (savedFallbacks && typeof savedFallbacks === "object") {
            unreadFallbacks = savedFallbacks;
        }
    }
}

definePlugin({
    name: "ChannelTabs",
    requiresRestart: true,
    description: "Enable Discord's channel tabs and add bookmarks, folders and unread counts.",
    tags: ["Appearance", "Customisation", "Organisation", "Servers"],
    authors: [Devs.TheSun, Devs.TheKodeToad, EquicordDevs.keifufu, Devs.Nickyux, EquicordDevs.DiabeloDEV, EquicordDevs.justjxke, EquicordDevs.keircn],
    settings,
    contextMenus: {
        "channel-mention-context": contextMenuPatch,
        "channel-context": contextMenuPatch,
        "thread-context": contextMenuPatch,
        "gdm-context": contextMenuPatch,
    },

    async start() {
        const myRun = ++runId;
        loadedAccount = accountKey();
        removeBookmarks = addChannelToolbarButton("channel-bookmarks", () => {
            const node = renderBookmarkRow(true);
            return node ? { node, onAction: ({ action }) => handleBookmarkAction(action ?? "") } : null;
        });
        await hydrateFromStorage(myRun);
    },

    stop() {
        runId++;
        removeBookmarks?.();
        removeBookmarks = undefined;
        manager?.close();
        manager = undefined;
        loadedAccount = undefined;
        unreadStates.clear();
        expandedFolders.clear();
    },

    gateway: {
        READY(data: { read_state?: ReadEntry[] | { entries?: ReadEntry[]; }; }) {
            if (loadedAccount !== accountKey()) {
                manager?.close();
                expandedFolders.clear();
                unreadStates.clear();
                loadedAccount = accountKey();
                void hydrateFromStorage(++runId);
            }
            const entries = Array.isArray(data?.read_state) ? data.read_state : data?.read_state?.entries;
            if (Array.isArray(entries)) {
                const tracked = new Set<string>();
                for (const item of getBookmarks()) {
                    if (isBookmarkFolder(item)) {
                        for (const bookmark of item.bookmarks) tracked.add(bookmark.channelId);
                    } else tracked.add(item.channelId);
                }
                for (const rs of entries) {
                    if (typeof rs?.id !== "string" || rs.read_state_type) continue;
                    const mentionCount = Number(rs.mention_count) || 0;
                    if (!mentionCount && !unreadStates.has(rs.id) && !tracked.has(rs.id)) continue;
                    const latest = ChannelStore.getChannel(rs.id)?.last_message_id;
                    const ack = rs.last_message_id ?? rs.last_acked_id;
                    const unread = typeof latest === "string" && typeof ack === "string"
                        ? newer(latest, ack)
                        : unreadStates.get(rs.id)?.hasUnread ?? false;
                    unreadStates.set(rs.id, {
                        channelId: rs.id,
                        latest, acked: ack,
                        hasUnread: mentionCount > 0 || unread,
                        mentionCount,
                        unreadCount: mentionCount,
                    });
                }
                persistUnreadFallbacks();
            }
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            const cid = typeof msg?.channel_id === "string" ? msg.channel_id : "";
            if (!cid) return;
            const myId = UserStore.getCurrentUser()?.id;
            if (myId && msg?.author?.id === myId) return;

            if (!findBookmarkByChannelId(cid)) return;

            const mentioned = Boolean(msg.mention_everyone) || (Array.isArray(msg.mentions) && msg.mentions.some((u: any) => u?.id === myId));
            const prev = unreadStates.get(cid);
            const id = typeof msg.id === "string" ? msg.id : undefined;
            if (id && ((prev?.latest && !newer(id, prev.latest)) || (prev?.acked && !newer(id, prev.acked)))) return;
            unreadStates.set(cid, {
                channelId: cid,
                latest: id ?? prev?.latest, acked: prev?.acked,
                hasUnread: true,
                mentionCount: (prev?.mentionCount ?? 0) + (mentioned ? 1 : 0),
                unreadCount: (prev?.unreadCount ?? 0) + 1,
            });
            persistUnreadFallbacks();
        },
        MESSAGE_ACK(data: { channel_id?: string; message_id?: string; ack_type?: number; read_state_type?: number; manual?: boolean; mention_count?: number; }) {
            const cid = typeof data?.channel_id === "string" ? data.channel_id : "";
            const prev = unreadStates.get(cid);
            if (!prev || (data.ack_type ?? data.read_state_type ?? 0) !== 0) return;
            const acked = data.message_id ?? prev.latest;
            if (!data.manual && acked && prev.acked && newer(prev.acked, acked)) return;
            const pending = !!(prev.latest && acked && newer(prev.latest, acked));
            const mentionCount = data.mention_count ?? (pending ? prev.mentionCount : 0);
            unreadStates.set(cid, {
                ...prev, acked, mentionCount, hasUnread: pending || mentionCount > 0,
                unreadCount: pending ? prev.unreadCount : mentionCount,
            });
            persistUnreadFallbacks();
        },
    },
});
