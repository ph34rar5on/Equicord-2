import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { addHeaderBarButton, updateHeaderBarButton } from "@api/HeaderBar";
import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { confirmAction, openModal } from "@utils/modal";
import { openChannel } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const PinOrder = {
    LastMessage: 0,
    Custom: 1,
} as const;

const DEFAULT_COLOR = 10070709;
const LEGACY_STORE_KEY = "PinDMs_pinnedChannels";
const latest = new Map<string, string>();
let panelOwner = "";
let page = 0;
const PAGE_SIZE = 8;

interface Category {
    id: string;
    name: string;
    color: number;
    collapsed?: boolean;
    channels: string[];
}

let removeButton: (() => void) | undefined;
let stopped = false;

const settings = definePluginSettings({
    pinOrder: {
        type: OptionType.SELECT,
        description: "Which order should pinned DMs be displayed in?",
        options: [
            { label: "Most recent message", value: PinOrder.LastMessage, default: true },
            { label: "Custom (right click channels to reorder)", value: PinOrder.Custom },
        ],
        onChange: () => { if (panelOwner) renderPins(); },
    },
    canCollapseDmSection: {
        displayName: "Can Collapse DM Section",
        type: OptionType.BOOLEAN,
        description: "Allow uncategorised DMs section to be collapsable",
        default: false,
    },
    dmSectionCollapsed: {
        displayName: "DM Section Collapsed",
        type: OptionType.BOOLEAN,
        description: "Collapse DM section",
        default: false,
        hidden: true,
    },
    friendsSidebarGroupDms: {
        type: OptionType.BOOLEAN,
        description: "Show pinned group DMs in the friends sidebar.",
        default: true,
    },
    userBasedCategoryList: {
        type: OptionType.CUSTOM,
        default: {} as Record<string, Category[]>,
        description: "",
        onChange() {
            refreshMemberListDecorators();
            if (panelOwner) renderPins();
        },
    },
});

function currentUserId(): string {
    return String(UserStore.getCurrentUser()?.id || "default");
}

function getCategoriesFor(userId: string): Category[] {
    const map = settings.store.userBasedCategoryList;
    const list = map && typeof map === "object" ? map[userId] : undefined;
    return Array.isArray(list) ? list : [];
}

function getCategories(): Category[] {
    return getCategoriesFor(currentUserId());
}

function saveCategoriesFor(userId: string, categories: Category[]): void {
    const existing = settings.store.userBasedCategoryList;
    const base = existing && typeof existing === "object" ? existing : {};
    settings.store.userBasedCategoryList = {
        ...base,
        [userId]: categories.map(c => ({ ...c, channels: [...c.channels] })),
    };
    if (userId === currentUserId()) {
        refreshMemberListDecorators();
        if (panelOwner) renderPins();
    }
}

function saveCategories(categories: Category[]): void {
    saveCategoriesFor(currentUserId(), categories);
}

function getAllPinnedIds(userId = currentUserId()): string[] {
    return getCategoriesFor(userId).flatMap(c => c.channels);
}

function isPinned(channelId: string): boolean {
    return getCategories().some(c => c.channels.includes(channelId));
}

function ensureDefaultCategory(categories: Category[]): Category {
    if (categories.length > 0) return categories[0];
    const created: Category = {
        id: `cat-${Date.now()}`,
        name: "Pinned",
        color: DEFAULT_COLOR,
        collapsed: false,
        channels: [],
    };
    categories.push(created);
    return created;
}

function moveChannel(channelId: string, direction: -1 | 1): boolean {
    const categories = getCategories().map(c => ({ ...c, channels: [...c.channels] }));
    const cat = categories.find(c => c.channels.includes(channelId));
    if (!cat) return false;
    const idx = cat.channels.indexOf(channelId);
    const nextIdx = idx + direction;
    if (nextIdx < 0 || nextIdx >= cat.channels.length) return false;
    [cat.channels[idx], cat.channels[nextIdx]] = [cat.channels[nextIdx], cat.channels[idx]];
    saveCategories(categories);
    return true;
}

function canMoveChannel(channelId: string | undefined, direction: -1 | 1): boolean {
    if (!channelId) return false;
    const cat = getCategories().find(c => c.channels.includes(channelId));
    if (!cat) return false;
    const nextIdx = cat.channels.indexOf(channelId) + direction;
    return nextIdx >= 0 && nextIdx < cat.channels.length;
}

function channelRecipientIds(ch: Record<string, any> | undefined): string[] {
    if (!ch) return [];
    if (Array.isArray(ch.recipient_ids)) return ch.recipient_ids.map(String);
    if (Array.isArray(ch.recipients)) {
        return ch.recipients
            .map((r: any) => (typeof r === "string" ? r : r?.id))
            .filter((id: unknown): id is string => typeof id === "string" || typeof id === "number")
            .map(String);
    }
    return [];
}

function findDmChannelForUser(userId: string): string | undefined {
    const dm = ChannelStore.getChannels().find(ch => Number(ch?.type) === 1 && channelRecipientIds(ch).includes(userId));
    return dm?.id ? String(dm.id) : undefined;
}

function resolveUserDmTarget(event: { channelId?: string; userId?: string; }): string | undefined {
    const ch = event.channelId ? ChannelStore.getChannel(event.channelId) : undefined;
    const isPrivate = ch && Number(ch.type) === 1 && event.userId && channelRecipientIds(ch).includes(event.userId);
    return (isPrivate ? event.channelId : undefined)
        || (event.userId ? findDmChannelForUser(event.userId) : undefined);
}

function categoryColor(color = DEFAULT_COLOR): string {
    return `#${color.toString(16).padStart(6, "0")}`;
}

function refreshPinnedChannel({ id }: { id: string }) {
    if (!id || !isPinned(id)) return;
    refreshMemberListDecorators();
    if (panelOwner) renderPins();
}

function renderPins(): void {
    if (panelOwner !== currentUserId()) panelOwner = "";
    if (!panelOwner) {
        page = 0;
        updateHeaderBarButton("pin-dms", { icon: "icons/Pin.svg", tooltip: "Pinned DMs", active: false, popout: null });
        return;
    }
    const children: Equicord.UiNode[] = [];
    const categories = getCategories();
    for (const [index, category] of categories.entries()) {
        const { id, name, color, collapsed } = category;
        const actions: Equicord.UiNode[] = [
            { type: "dot", color: categoryColor(color), size: 10 },
            {
                type: "button", id: `toggle-${id}`, label: name, action: `toggle:${id}`, size: "small",
                icon: collapsed ? "icons/ChevronSmallRight.svg" : "icons/ChevronSmallDown.svg",
            },
            { type: "button", id: `edit-${id}`, label: "", tooltip: "Edit", icon: "icons/Pencil.svg", size: "small", action: `edit:${id}` },
        ];
        if (index > 0) actions.push({ type: "button", id: `up-${id}`, label: "", tooltip: "Move Up", icon: "icons/ChevronSmallUp.svg", action: `up:${id}` });
        if (index + 1 < categories.length) actions.push({ type: "button", id: `down-${id}`, label: "", tooltip: "Move Down", icon: "icons/ChevronSmallDown.svg", action: `down:${id}` });
        actions.push({ type: "button", id: `delete-${id}`, label: "", tooltip: "Delete", icon: "icons/Trash.svg", color: "danger", action: `delete:${id}` });
        children.push({
            type: "row", gap: 4, align: "center", wrap: true, children: actions,
        });
        if (collapsed) continue;
        const channels = category.channels.flatMap(channelId => {
            const channel = ChannelStore.getChannel(channelId);
            if (channel?.type !== 1 && channel?.type !== 3) return [];
            const cached = String(channel.last_message_id ?? "0").padStart(20, "0");
            const recent = latest.get(channelId) ?? "";
            const last = recent > cached ? recent : cached;
            return [{ channelId, channel, last }];
        });
        if (settings.store.pinOrder !== PinOrder.Custom) channels.sort((a, b) => b.last.localeCompare(a.last));
        for (const { channelId, channel } of channels) {
            const label = channel.name || channelRecipientIds(channel).map(userId => {
                const user = UserStore.getUser(userId);
                return user?.global_name || user?.username || userId;
            }).join(", ");
            children.push({
                type: "button", id: `dm-${channelId}`, label: label || channelId,
                variant: "secondary", action: `open:${channelId}`,
            });
        }
    }
    const pages = Math.max(1, Math.ceil(children.length / PAGE_SIZE));
    page = Math.min(pages - 1, Math.max(0, page));
    const visible = children.slice(page * PAGE_SIZE, (page + 1) * PAGE_SIZE);
    if (pages > 1) visible.push({
        type: "row", gap: 6, align: "center", justify: "between",
        children: [
            { type: "button", id: "previous", label: "Previous", disabled: page === 0, action: "previous" },
            { type: "text", text: `${page + 1} / ${pages}` },
            { type: "button", id: "next", label: "Next", disabled: page === pages - 1, action: "next" },
        ],
    });
    visible.push({ type: "button", id: "add-category", label: "Add Category", size: "small", action: "add" });
    updateHeaderBarButton("pin-dms", {
        icon: "icons/Pin.svg", tooltip: "Pinned DMs", active: true,
        popout: { type: "stack", gap: 6, children: visible },
    });
}

function openCategoryModal(channelId?: string, category?: Category): void {
    const owner = currentUserId();
    let name = category?.name ?? `Pin Category ${getCategories().length + 1}`;
    let color = category?.color ?? DEFAULT_COLOR;
    const body = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "heading", title: "Name" },
            { type: "input", id: "pindms-name", value: name, action: "name" },
            { type: "heading", title: "Color" },
            { type: "color", id: "pindms-color", value: categoryColor(color), action: "color" },
        ],
    });
    const footer = (): Equicord.CustomModalFooterButton[] => [{ label: category ? "Save" : "Create", variant: "primary", disabled: !name.trim(), action: "save" }];
    const modal = openModal({
        title: category ? "Edit Category" : "New Category",
        size: "sm",
        body: body(),
        footer: footer(),
        onAction(action, value) {
            if (action === "name") name = value ?? "";
            else if (action === "color" && /^#?[0-9a-f]{6}$/i.test(value ?? "")) color = parseInt(value!.replace("#", ""), 16);
            else if (action === "save" && name.trim()) {
                if (stopped || owner !== currentUserId()) return modal.close();
                name = name.trim();
                if (category) {
                    saveCategories(getCategories().map(c => c.id === category.id ? { ...c, name, color } : c));
                } else if (!channelId || !isPinned(channelId)) {
                    saveCategories([...getCategories(), { id: `cat-${Date.now()}`, name, color, collapsed: false, channels: channelId ? [channelId] : [] }]);
                }
                modal.close();
                return;
            }
            modal.update({ body: body(), footer: footer() });
        },
    });
}

function createPinMenuItem(channelId: string): Equicord.ContextMenuRow {
    const categories = getCategories();
    const pinned = isPinned(channelId);
    const custom = settings.store.pinOrder === PinOrder.Custom;
    const children: Equicord.ContextMenuChildItem[] = pinned
        ? [
            {
                id: "vc-unpin-dm",
                label: "Unpin DM",
                danger: true,
                onClick: () => saveCategories(getCategories().map(c => ({ ...c, channels: c.channels.filter(id => id !== channelId) }))),
            },
            ...custom && canMoveChannel(channelId, -1) ? [{ id: "move-up", label: "Move Up", onClick: () => moveChannel(channelId, -1) }] : [],
            ...custom && canMoveChannel(channelId, 1) ? [{ id: "move-down", label: "Move Down", onClick: () => moveChannel(channelId, 1) }] : [],
        ]
        : [
            { id: "vc-add-category", label: "Add Category", onClick: () => openCategoryModal(channelId) },
            ...categories.length ? [{ type: "separator" as const }] : [],
            ...categories.map(category => ({
                id: `pin-category-${category.id}`,
                label: category.name,
                onClick: () => saveCategories(getCategories().map(c => c.id === category.id && !c.channels.includes(channelId) ? { ...c, channels: [...c.channels, channelId] } : c)),
            })),
        ];
    return { id: "vc-pin-dm", label: "Pin DMs", children };
}

const groupDmContext: NavContextMenuPatchCallback = (children, { channelId }) => {
    if (!channelId) return;
    findGroupChildrenByChildId("leave", children, true)?.unshift(createPinMenuItem(channelId));
};

const userContext: NavContextMenuPatchCallback = (children, context) => {
    const type = context.channelId ? Number(ChannelStore.getChannel(context.channelId)?.type) : undefined;
    if (type === 3) return groupDmContext(children, context);
    const closeDm = findGroupChildrenByChildId("close-dm", children);
    const channelId = type === 1 ? context.channelId : resolveUserDmTarget(context);
    if (!channelId) return;
    if (closeDm) {
        closeDm.splice(closeDm.findIndex(row => row?.id === "close-dm"), 0, createPinMenuItem(channelId));
        return;
    }
    const messageUser = findGroupChildrenByChildId("message-user", children);
    messageUser?.splice(messageUser.findIndex(row => row?.id === "message-user") + 1, 0, createPinMenuItem(channelId));
};

async function migratePinsForUser(userId: string): Promise<void> {
    if (stopped || !userId || userId === "default") return;

    // Move any pins accidentally stored under "default" prior to READY into the authenticated user bucket.
    const defaultCats = getCategoriesFor("default");
    if (defaultCats.length > 0 && getCategoriesFor(userId).length === 0) {
        saveCategoriesFor(userId, defaultCats);
        const existing = settings.store.userBasedCategoryList;
        if (existing && typeof existing === "object") {
            const next = { ...existing };
            delete next.default;
            settings.store.userBasedCategoryList = next;
        }
    }

    const saved = await DataStore.get<string[]>(LEGACY_STORE_KEY);
    if (stopped) return;
    if (Array.isArray(saved) && saved.length > 0 && getAllPinnedIds(userId).length === 0) {
        const legacyIds = saved.filter(x => typeof x === "string");
        if (legacyIds.length > 0) {
            const categories = getCategoriesFor(userId).map(c => ({ ...c, channels: [...c.channels] }));
            const cat = ensureDefaultCategory(categories);
            for (const id of legacyIds) {
                if (!cat.channels.includes(id)) cat.channels.push(id);
            }
            saveCategoriesFor(userId, categories);
            await DataStore.del(LEGACY_STORE_KEY);
        }
    }
}

definePlugin({
    name: "PinDMs",
    description: "Right-click DMs to pin them in categories. Open Pinned DMs from the header.",
    tags: ["Friends", "Organisation"],
    authors: [Devs.Ven, Devs.Aria],
    isVencord: true,
    settings,

    contextMenus: {
        "gdm-context": groupDmContext,
        "user-context": userContext,
        "channel-context": userContext,
    },

    renderMemberListDecorator({ channel, type }) {
        if (type !== "dm" || !channel?.id) return null;
        const category = getCategories().find(c => c.channels.includes(String(channel.id)));
        if (!category) return null;
        return {
            icon: "icons/Pin.svg", size: 14, color: categoryColor(category.color), tooltip: category.name,
            onClick() {
                panelOwner = currentUserId();
                renderPins();
            },
        };
    },

    start() {
        stopped = false;
        removeButton?.();
        removeButton = addHeaderBarButton("pin-dms", {
            icon: "icons/Pin.svg", tooltip: "Pinned DMs",
            onClick({ action }) {
                const owner = currentUserId();
                if (!action) {
                    panelOwner = panelOwner === owner ? "" : owner;
                    return renderPins();
                }
                if (owner !== panelOwner) return renderPins();
                if (action === "next" || action === "previous") {
                    page += action === "next" ? 1 : -1;
                    return renderPins();
                }
                if (action === "add") return openCategoryModal();
                const [command, id] = action.split(":");
                if (command === "open") {
                    const channel = ChannelStore.getChannel(id);
                    if (isPinned(id) && (channel?.type === 1 || channel?.type === 3) && openChannel?.(id, null)) {
                        panelOwner = "";
                    }
                    return renderPins();
                }
                const categories = [...getCategories()];
                const index = categories.findIndex(c => c.id === id);
                const category = categories[index];
                if (!category) return;
                if (command === "edit") return openCategoryModal(undefined, category);
                if (command === "delete") {
                    confirmAction({
                        title: "Delete Category",
                        body: `Delete "${category.name}" and unpin its DMs?`,
                        confirmText: "Delete",
                        onConfirm() {
                            if (!stopped && owner === currentUserId()) saveCategories(getCategories().filter(c => c.id !== id));
                        },
                    });
                    return;
                }
                if (command === "toggle") {
                    categories[index] = { ...category, collapsed: !category.collapsed };
                } else if (command === "up" || command === "down") {
                    const next = index + (command === "up" ? -1 : 1);
                    if (!categories[next]) return;
                    [categories[index], categories[next]] = [categories[next], category];
                } else return;
                saveCategories(categories);
            },
        });

        const meId = UserStore.getCurrentUser()?.id;
        if (typeof meId === "string" && meId) {
            void migratePinsForUser(meId);
        }
    },

    stop() {
        stopped = true;
        panelOwner = "";
        latest.clear();
        removeButton?.();
        removeButton = undefined;
    },

    gateway: {
        READY(data: { user?: { id?: string } }) {
            latest.clear();
            panelOwner = "";
            renderPins();
            refreshMemberListDecorators();
            if (typeof data?.user?.id === "string" && data.user.id) {
                void migratePinsForUser(data.user.id);
            }
        },
        MESSAGE_CREATE({ guild_id, channel_id, id }) {
            if (guild_id || !channel_id || !id || !isPinned(channel_id)) return;
            const next = String(id).padStart(20, "0");
            if (next <= (latest.get(channel_id) ?? "")) return;
            latest.set(channel_id, next);
            if (panelOwner && settings.store.pinOrder !== PinOrder.Custom) renderPins();
        },
        CHANNEL_CREATE: refreshPinnedChannel,
        CHANNEL_UPDATE: refreshPinnedChannel,
        CHANNEL_DELETE({ id }) {
            latest.delete(id);
            refreshPinnedChannel({ id });
        },
    },
});
