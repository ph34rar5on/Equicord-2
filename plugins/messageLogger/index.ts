import { refreshLocale, t } from "./i18n";
import { messageBody, spans } from "./format";
import { addContextMenuItem } from "@api/ContextMenu";
import { pickJson, saveJson } from "@api/Files";
import { addMessageAccessory, refreshMessageAccessories, removeMessageAccessory } from "@api/MessageAccessories";
import { addMessagePopoverButton, removeMessagePopoverButton } from "@api/MessagePopover";
import { updateMessage } from "@api/MessageUpdater";
import { showNotification } from "@api/Notifications";
import { RestAPI } from "@api/RestAPI";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore, SelectedChannelStore, MessageStore, UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { Devs, EquicordDevs } from "@utils/constants";
import { confirmAction, openModal } from "@utils/modal";
import { reactorAvatar } from "@utils/reactionUsers";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { buildViewSegments, createMessageDiff, type DiffPart } from "./diff";
import { logKey, type LoggedAttachment, type LoggedEntry } from "./search";
import { BLOCKED_EXTS, createSettings } from "./settings";
import { formatTimestamp, openViewer, receivePreview, type LogFilter } from "./viewer";

const EPHEMERAL = 64;
const ADMINISTRATOR = 1n << 3n;
const MANAGE_MESSAGES = 1n << 13n;
const VENBOT_USER_ID = "1017176847865352332";
const EQUIBOT_USER_ID = "1243063117852835941";
const VC_SUPPORT_CATEGORY_ID = "1108135649699180705";
const SUPPORT_CHANNEL_ID = "1297590739911573585";
const MAX_CACHE = 2000;


interface EditEntry {
    content: string;
    timestamp: number;
}

interface CachedMessage {
    id: string;
    channelId: string;
    guildId?: string;
    authorId?: string;
    avatar?: string | null;
    displayName?: string | null;
    authorBot: boolean;
    author: string;
    webhookId?: string;
    mentionsMe: boolean;
    embedFlags: ReturnType<typeof embedFlags>;
    flags: number;
    content: string;
    timestamp: number;
    firstEditTimestamp: number;
    deleted: boolean;
    replyTo?: string;
    previewDeleted?: boolean;
    highlightHidden: boolean;
    history: EditEntry[];
    attachments: any[];
    deletedAttachmentIds: Set<string>;
}

interface ChannelMeta {
    guildId?: string;
    parentId?: string;
}

let removeStyle: (() => void) | null = null;
const cleanups: (() => void)[] = [];
let selfId: string | null = null;
const cache = new Map<string, CachedMessage>();
const nonces = new Map<string, string>();
const channels = new Map<string, ChannelMeta>();
const selfRolesByGuild = new Map<string, Set<string>>();
const disabledDiffMessages = new Set<string>();

// Phoenix measures the italic deleted-reference label by advance width.
// During cached redraws the chat document is absent from the selector path.
// Match the two keyed wrappers around the anonymous div instead. Exclude
// indexed children, including the toolbar actions.
const REPLY_OVERHANG_CSS = `
#el[data-native-key] > div:not([id]) > #el[data-native-key]:not(:nth-child(odd)):not(:nth-child(even)) {
    padding-right: 2px;
}`;

function refreshAllLoggedRows(): void {
    for (const anchor of restored.keys()) refreshMessageAccessories(anchor);
    for (const entry of cache.values()) {
        if (doesHaveHistory(entry) || entry.previewDeleted) {
            syncRowVisuals(entry);
        }
    }
}

const settings = createSettings({
    accountId: () => selfId,
    count: () => getLogs().length,
    clear: () => saveLogs([]),
    refreshAllLoggedRows, openExceptions, openLogsModal,
    refreshRestoration() {
        if (!settings.store.saveMessages || !settings.store.logDeletes) {
            const anchors = [...restored.keys()];
            resetPages();
            for (const id of anchors) refreshMessageAccessories(id);
            return;
        }
        const channel = getActiveChannelId();
        if (channel) schedulePage(channel);
    },
    handleImportLogs, handleExportLogs, files,
});

function getSelfId(): string | null {
    return selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? UserStore.getCurrentUser()!.id : null);
}

function toBigInt(val: unknown): bigint {
    if (typeof val === "bigint") return val;
    if (typeof val === "number" && Number.isFinite(val)) return BigInt(Math.trunc(val));
    if (typeof val === "string" && /^\d+$/.test(val)) return BigInt(val);
    return 0n;
}

function recordGuildSelfRoles(g: Record<string, any>, myId?: string | null, mergedMembers?: any[]): void {
    const gId = typeof g?.id === "string" ? g.id : "";
    const uid = myId || getSelfId();
    if (!gId || !uid) return;
    let member: any;
    if (Array.isArray(mergedMembers)) {
        member = mergedMembers.find(m => String(m?.user_id ?? m?.user?.id ?? "") === uid);
        if (!member && mergedMembers.length === 1 && Array.isArray(mergedMembers[0]?.roles) && !mergedMembers[0]?.user_id && !mergedMembers[0]?.user?.id) {
            member = mergedMembers[0];
        }
    }
    if (!member && Array.isArray(g.members)) {
        member = g.members.find((m: any) => String(m?.user?.id ?? m?.user_id ?? "") === uid);
    }
    if (member && Array.isArray(member.roles)) {
        selfRolesByGuild.set(gId, new Set(member.roles.map(String)));
    }
}

function canManageMessagesInChannel(channelId: string, myId: string): boolean {
    const ch = ChannelStore.getChannel(channelId);
    if (ch?.type === 1 || ch?.type === 3) return false;
    const guildId = typeof ch?.guild_id === "string" ? ch.guild_id : getChannelMeta(channelId).guildId;
    if (!guildId) return false;

    const guild = GuildStore.getGuild(guildId);
    if (!guild) return true;
    if (String(guild.owner_id ?? "") === myId) return true;

    let memberRoleIds = selfRolesByGuild.get(guildId);
    if (!memberRoleIds && Array.isArray(guild.members)) {
        const selfMember = guild.members.find((m: any) => String(m?.user?.id ?? m?.user_id ?? "") === myId);
        if (selfMember && Array.isArray(selfMember.roles)) {
            memberRoleIds = new Set(selfMember.roles.map(String));
            selfRolesByGuild.set(guildId, memberRoleIds);
        }
    }
    if (!memberRoleIds) return true;

    const guildRoles: any[] = Array.isArray(guild.roles) ? guild.roles : [];
    const everyoneRole = guildRoles.find(r => String(r?.id ?? "") === guildId);
    let perms = everyoneRole ? toBigInt(everyoneRole.permissions) : 0n;
    for (const r of guildRoles) {
        if (r?.id && memberRoleIds.has(String(r.id))) {
            perms |= toBigInt(r.permissions);
        }
    }
    if ((perms & ADMINISTRATOR) !== 0n) return true;

    const overwrites: any[] = Array.isArray(ch?.permission_overwrites) ? ch.permission_overwrites : [];
    const everyoneOw = overwrites.find(ow => ow && String(ow.id ?? "") === guildId);
    if (everyoneOw) {
        perms &= ~toBigInt(everyoneOw.deny);
        perms |= toBigInt(everyoneOw.allow);
    }
    let roleDeny = 0n;
    let roleAllow = 0n;
    for (const ow of overwrites) {
        if (!ow) continue;
        const owId = String(ow.id ?? "");
        if (owId && owId !== guildId && (ow.type === 0 || ow.type === "role" || ow.type === undefined) && memberRoleIds.has(owId)) {
            roleDeny |= toBigInt(ow.deny);
            roleAllow |= toBigInt(ow.allow);
        }
    }
    perms &= ~roleDeny;
    perms |= roleAllow;

    const userOw = overwrites.find(
        ow => ow && String(ow.id ?? "") === myId && (ow.type === 1 || ow.type === "member" || ow.type === undefined),
    );
    if (userOw) {
        perms &= ~toBigInt(userOw.deny);
        perms |= toBigInt(userOw.allow);
    }

    return (perms & MANAGE_MESSAGES) !== 0n;
}

function recordChannel(ch: Record<string, any>, guildId?: string): void {
    if (!ch || typeof ch.id !== "string") return;
    channels.set(ch.id, {
        guildId: typeof ch.guild_id === "string" ? ch.guild_id : guildId,
        parentId: typeof ch.parent_id === "string" ? ch.parent_id : undefined,
    });
}

function getChannelMeta(channelId: string): ChannelMeta {
    const cached = channels.get(channelId);
    if (cached) return cached;
    const ch = ChannelStore.getChannel(channelId);
    return {
        guildId: typeof ch?.guild_id === "string" ? ch.guild_id : undefined,
        parentId: typeof ch?.parent_id === "string" ? ch.parent_id : undefined,
    };
}

function replyTarget(message: { type?: number; message_reference?: { type?: number; message_id?: string }; referenced_message?: { id?: string } | null } | undefined): string | undefined {
    if (message?.message_reference?.type === 1 || (message?.type != null && message.type !== 19)) return;
    return message?.message_reference?.message_id ?? message?.referenced_message?.id;
}

function putCached(msg: CachedMessage): void {
    const limit = Math.max(0, Math.floor(settings.store.cacheLimit));
    while (limit > 0 && !cache.has(msg.id) && cache.size >= limit) {
        const oldest = cache.keys().next().value;
        if (oldest === undefined) break;
        disabledDiffMessages.delete(oldest);
        cache.delete(oldest);
    }
    if (msg.replyTo && msg.previewDeleted === undefined) {
        const original = cache.get(msg.replyTo);
        msg.previewDeleted = Boolean(original?.deleted && !original.highlightHidden);
    }
    cache.set(msg.id, msg);
}

function parseTimestampMs(raw: unknown): number {
    if (typeof raw === "number" && Number.isFinite(raw)) return raw;
    if (typeof raw === "string") {
        const ms = Date.parse(raw);
        if (Number.isFinite(ms)) return ms;
    }
    return Date.now();
}

function getOrHydrateCached(channelId: string, messageId: string, guildId?: string): CachedMessage {
    const existing = cache.get(messageId);
    if (existing) return existing;
    const fromStore = MessageStore.getMessage(channelId, messageId);
    const ts = parseTimestampMs(fromStore?.timestamp);
    const firstEditTs = fromStore?.edited_timestamp ? parseTimestampMs(fromStore.edited_timestamp) : ts;
    const entry: CachedMessage = {
        id: messageId,
        channelId,
        replyTo: replyTarget(fromStore),
        avatar: fromStore?.author?.avatar,
        displayName: fromStore?.member?.nick ?? fromStore?.author?.global_name,
        guildId: guildId ?? (typeof fromStore?.guild_id === "string" ? fromStore.guild_id : undefined),
        authorId: typeof fromStore?.author?.id === "string" ? fromStore.author.id : undefined,
        author: String(fromStore?.author?.username ?? fromStore?.author?.id ?? "Unknown"),
        webhookId: fromStore?.webhook_id,
        mentionsMe: doesMentionMe(fromStore ?? {}),
        embedFlags: embedFlags(fromStore?.embeds),
        authorBot: Boolean(fromStore?.author?.bot),
        flags: Number(fromStore?.flags) || 0,
        content: typeof fromStore?.content === "string" ? fromStore.content : "",
        timestamp: ts,
        firstEditTimestamp: firstEditTs,
        deleted: nativeHistory.get(messageId) === channelId,
        highlightHidden: false,
        history: [],
        attachments: Array.isArray(fromStore?.attachments) ? fromStore.attachments.slice() : [],
        deletedAttachmentIds: new Set(),
    };
    putCached(entry);
    return entry;
}

function shouldIgnore(
    msg: CachedMessage,
    isEdit: boolean,
): boolean {
    if (isEdit ? !settings.store.logEdits : !settings.store.logDeletes) return true;
    if (((msg.flags ?? 0) & EPHEMERAL) === EPHEMERAL) return true;

    const myId = getSelfId();
    if (myId && settings.store.ignoreSelf && msg.authorId === myId) return true;
    if (myId && isEdit && settings.store.ignoreSelfEdits && msg.authorId === myId) return true;
    const { parentId, guildId = msg.guildId } = getChannelMeta(msg.channelId);
    const s = settings.store;
    const denied = parseIdSet(s.blacklistedIds);
    const ids = [msg.authorId, msg.channelId, parentId, guildId];
    if (ids.some(id => id && denied.has(id))) return true;
    const allowed = parseIdSet(s.whitelistedIds);
    const authorAllowed = msg.authorId && allowed.has(msg.authorId);
    if (!authorAllowed && ((s.ignoreBots && msg.authorBot) || (s.ignoreWebhooks && msg.webhookId))) return true;
    if (msg.authorId === VENBOT_USER_ID && parentId === VC_SUPPORT_CATEGORY_ID) return true;
    if (msg.authorId === EQUIBOT_USER_ID && msg.channelId === SUPPORT_CHANNEL_ID) return true;
    if (ids.some(id => id && allowed.has(id))) return false;
    if (s.alwaysLogCurrentChannel && msg.channelId === getActiveChannelId()) return false;
    if (!guildId && s.alwaysLogDirectMessages) return false;
    const muted = guildId ? mutedGuilds.get(guildId) : undefined;
    if (muted && ((s.ignoreMutedGuilds && muted.muted)
        || (s.ignoreMutedChannels && muted.channels.get(msg.channelId))
        || (s.ignoreMutedCategories && parentId && muted.channels.get(parentId)))) return true;

    return false;
}

function doesHaveHistory(entry: CachedMessage | undefined): boolean {
    if (!entry) return false;
    return entry.deleted || entry.history.length > 0 || entry.deletedAttachmentIds.size > 0;
}

interface StructuredEditLine {
    segments: DiffPart[];
    suffix: string;
}

function fragileMarkdown(content: string) {
    return /\x60|\|\||\[[^\]]+\]\(|(?:^|\n)#{1,3} |\*[^*\n]+\*|~~.+?~~|\b_.+?_\b/.test(content);
}

function buildStructuredEditLines(entry: CachedMessage): StructuredEditLine[] {
    if (entry.history.length === 0) return [];
    if (!settings.store.inlineEdits) return [{ segments: [], suffix: t("(edited)") }];
    const diffActive = settings.store.showEditDiffs && !disabledDiffMessages.has(entry.id)
        && !entry.history.some(edit => fragileMarkdown(edit.content)) && !fragileMarkdown(entry.content);

    if (diffActive && settings.store.separatedDiffs) {
        // Exact port of Original Equicord's aggregated separatedDiffs view:
        // Original content with removed words highlighted in red, then updated content with added words in green.
        const aggregated = createMessageDiff(entry.history[0].content, entry.content);
        const origSegs = buildViewSegments(aggregated, "original");
        const updSegs = buildViewSegments(aggregated, "updated");
        const lines: StructuredEditLine[] = [];
        if (origSegs.length > 0) {
            lines.push({ segments: origSegs, suffix: t("(edited)") });
        }
        if (updSegs.length > 0 && updSegs.some(s => s.type === "added")) {
            lines.push({ segments: updSegs, suffix: "" });
        }
        return lines;
    }

    return entry.history.map((edit, idx) => {
        const nextContent = idx === entry.history.length - 1 ? entry.content : entry.history[idx + 1].content;
        if (diffActive && edit.content !== nextContent) {
            return {
                segments: createMessageDiff(edit.content, nextContent),
                suffix: t("(edited)"),
            };
        }
        return {
            segments: [{ type: "unchanged", text: edit.content }],
            suffix: t("(edited)"),
        };
    });
}

// A preview represents the referenced message. It never adds history to the reply.
function syncReplyPreviews(original: CachedMessage): void {
    const highlight = original.deleted && !original.highlightHidden;
    for (const reply of cache.values()) {
        if (reply.replyTo !== original.id || reply.previewDeleted === highlight) continue;
        reply.previewDeleted = highlight;
        syncRowVisuals(reply);
    }
}

let compactHistory = false;

function refreshPresentation() {
    const compact = Boolean(equicord.userSettings.getSetting("textAndImages", "messageDisplayCompact"));
    if (refreshLocale() || compactHistory !== compact) {
        compactHistory = compact;
        refreshAllLoggedRows();
    }
}

function syncRowVisuals(entry: CachedMessage): void {
    const hasHistory = doesHaveHistory(entry);
    if (!hasHistory && !entry.previewDeleted) {
        updateMessage(entry.channelId, entry.id, {
            __equicordClearMessageLogger: true,
        });
        return;
    }
    updateMessage(entry.channelId, entry.id, {
        __equicordMessageLogger: {
            deleted: entry.deleted,
            replyPreviewDeleted: entry.replyTo ? Boolean(entry.previewDeleted) : null,
            deleteStyle: settings.store.deleteStyle,
            highlightHidden: entry.highlightHidden,
            collapsed: settings.store.collapseDeleted,
            compact: compactHistory,
            collapsedLabel: settings.store.collapseDeleted ? t("Deleted message \u00b7 Show") : null,
            hasHistory,
            diffDisabled: disabledDiffMessages.has(entry.id),
            showEditDiffs: settings.store.showEditDiffs,
            editLines: buildStructuredEditLines(entry).map(line => ({ ...line, segments: line.segments.flatMap(spans) })),
        },
    });
}

function clearMessageHistory(entry: CachedMessage): void {
    const wasDeleted = entry.deleted;
    entry.history = [];
    entry.attachments = entry.attachments.filter(a => !entry.deletedAttachmentIds.has(String(a?.id ?? "")));
    entry.deletedAttachmentIds.clear();
    entry.deleted = false;
    entry.highlightHidden = false;
    disabledDiffMessages.delete(entry.id);

    if (wasDeleted) {
        syncReplyPreviews(entry);
        if (nativeHistory.has(entry.id)) {
            removeNativeHistory(entry.id);
            return;
        }
        // Completely remove the deleted message from Phoenix's UI (matching Stable's mlDeleted dispatch).
        updateMessage(entry.channelId, entry.id, {
            __equicordHidden: true,
            __equicordClearMessageLogger: true,
        });
        cache.delete(entry.id);
    } else {
        updateMessage(entry.channelId, entry.id, {
            __equicordClearMessageLogger: true,
            attachments: entry.attachments,
        });
        if (entry.previewDeleted) syncRowVisuals(entry);
    }
}

function formatShortTime(ms: number): string {
    const d = new Date(ms);
    if (!Number.isFinite(d.getTime())) return "Edited";
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    const ss = String(d.getSeconds()).padStart(2, "0");
    return `${hh}:${mm}:${ss}`;
}

function openHistoryModal(entry: Pick<CachedMessage, "content" | "firstEditTimestamp" | "history">): void {
    if (entry.history.length === 0) return;

    const timestamps = [entry.firstEditTimestamp, ...entry.history.map(h => h.timestamp)];
    const contents = [...entry.history.map(h => h.content), entry.content];
    let currentTab = entry.history.length;
    let showDiff = Boolean(settings.store.showEditDiffs);

    const buildView = () => {
        const currentContent = contents[currentTab] ?? "";
        const compareTo = showDiff && currentTab !== contents.length - 1 && !fragileMarkdown(currentContent) && !fragileMarkdown(entry.content)
            ? contents[contents.length - 1]
            : undefined;

        const parts: DiffPart[] = compareTo !== undefined && currentContent !== compareTo
            ? createMessageDiff(currentContent, compareTo)
            : [{ type: "unchanged", text: currentContent || t("(empty)") }];

        const contentRowChildren = parts.map(part => messageBody(part.text,
            part.type === "added" ? "theme:text-positive" : part.type === "removed" ? "theme:text-danger" : "theme:text-default", 15));

        // Keep fenced code and spoiler boundaries intact when comparing revisions.
        if (showDiff && compareTo === undefined && currentTab !== contents.length - 1 && currentContent !== entry.content) {
            contentRowChildren.splice(0, contentRowChildren.length,
                messageBody(currentContent, "theme:text-danger", 15),
                messageBody(entry.content, "theme:text-positive", 15));
        }
        const tabItems = timestamps.map((ts, idx) => ({
            id: String(idx),
            label: idx === contents.length - 1 ? t("{0} (Current)", formatShortTime(ts)) : formatShortTime(ts),
        }));

        const body: Equicord.UiNode = {
            type: "stack",
            gap: 14,
            children: [
                {
                    type: "row",
                    justify: "between",
                    align: "center",
                    children: [
                        { type: "text", text: t("Show Diff"), size: 15, weight: 600, color: "theme:text-default" },
                        {
                            type: "button",
                            id: "ml-history-toggle-diff",
                            label: showDiff ? t("Diff: On") : t("Diff: Off"),
                            variant: showDiff ? "primary" : "secondary",
                            size: "small",
                            action: "toggle-diff",
                        },
                    ],
                },
                {
                    type: "tabs",
                    active: String(currentTab),
                    action: "tab",
                    items: tabItems,
                },
                {
                    type: "scroll",
                    id: "ml-history-scroll",
                    height: 260, reservedHeight: 280,
                    paddingY: 8,
                    children: [{
                        type: compareTo === undefined ? "stack" : "row",
                        wrap: true,
                        gap: compareTo === undefined ? 8 : 0,
                        children: contentRowChildren,
                    }],
                },
            ],
        };

        return { body };
    };

    const initial = buildView();
    const modal = openModal({
        title: t("Message Edit History"),
        size: "lg",
        body: initial.body,
        onAction(action) {
            if (action === "toggle-diff") {
                showDiff = !showDiff;
                modal.update(buildView());
                return;
            }
            if (action.startsWith("tab:")) {
                const idx = Number(action.slice(4));
                if (Number.isInteger(idx) && idx >= 0 && idx < contents.length) {
                    currentTab = idx;
                    modal.update(buildView());
                }
            }
        },
    });
}

function handleMessageDelete(channelId: string, messageId: string, guildId?: string): boolean {
    if (nativeHistory.get(messageId) === channelId) return true;
    const prev = getOrHydrateCached(channelId, messageId, guildId);
    if (!prev.authorId && !prev.content && !prev.attachments.length) {
        cache.delete(messageId);
        return false;
    }
    if (!shouldIgnore(prev, false)) {
        if (prev.deleted) return true;
        prev.deleted = true;
        // A cancelled delete keeps the actual Phoenix row. Remember ownership
        // independently of the bounded edit cache, just like a replayed row.
        if (prev.authorId && selfId && settings.store.saveMessages) nativeHistory.set(messageId, channelId);
        if (prev.authorId) recordLog(prev, "deleted");
        for (const a of prev.attachments) {
            if (a?.id) prev.deletedAttachmentIds.add(String(a.id));
        }
        putCached(prev);
        syncRowVisuals(prev);
        syncReplyPreviews(prev);
        return true; // keep message (drop delete)
    }
    cache.delete(messageId);
    return false;
}

let currentChannelId: string | null = null;

type GuildMuteState = {
    muted: boolean;
    channels: Map<string, boolean>;
};

const mutedGuilds = new Map<string, GuildMuteState>();

function isMutedEntry(entry: Record<string, any> | undefined): boolean {
    if (!entry?.muted) return false;
    const endTime = entry.mute_config?.end_time;
    if (typeof endTime === "string" && endTime) {
        const parsed = Date.parse(endTime);
        if (Number.isFinite(parsed) && parsed <= Date.now()) return false;
    }
    return true;
}

function recordGuildMuteState(entry: Record<string, any>): void {
    if (!entry || entry.guild_id == null) return;
    const channels = new Map<string, boolean>();
    if (Array.isArray(entry.channel_overrides)) {
        for (const override of entry.channel_overrides) {
            if (typeof override?.channel_id === "string") {
                channels.set(override.channel_id, isMutedEntry(override));
            }
        }
    }
    mutedGuilds.set(String(entry.guild_id), { muted: isMutedEntry(entry), channels });
}

function getActiveChannelId(): string | null {
    return SelectedChannelStore.getChannelId() || currentChannelId;
}

function parseIdSet(raw: string): Set<string> {
    const out = new Set<string>();
    for (const part of String(raw || "").split(",")) {
        const s = part.trim();
        if (s) out.add(s);
    }
    return out;
}

function toggleListId(listType: "blacklistedIds" | "whitelistedIds", id: string): void {
    const opposite = listType === "blacklistedIds" ? "whitelistedIds" : "blacklistedIds";
    const items = [...parseIdSet(settings.store[listType])];
    const oppItems = [...parseIdSet(settings.store[opposite])];

    const idx = items.indexOf(id);
    if (idx !== -1) {
        items.splice(idx, 1);
        settings.store[listType] = items.join(",");
        return;
    }

    const oppIdx = oppItems.indexOf(id);
    if (oppIdx !== -1) {
        oppItems.splice(oppIdx, 1);
        settings.store[opposite] = oppItems.join(",");
    }
    items.push(id);
    settings.store[listType] = items.join(",");
}

function listLabel(listType: "blacklistedIds" | "whitelistedIds", idType: "User" | "Server" | "Channel", id: string | undefined): string {
    const list = listType === "blacklistedIds" ? t("Never log") : t("Always log");
    if (!id) return t("{0} {1}", list, t(idType));
    if (parseIdSet(settings.store[listType === "blacklistedIds" ? "whitelistedIds" : "blacklistedIds"]).has(id)) return t("Move {0} to {1}", t(idType), list);
    return parseIdSet(settings.store[listType]).has(id) ? t("Remove {0} From {1}", t(idType), list) : t("{0} {1}", list, t(idType));
}

const initialized = new Set<string>();

function archiveKey() {
    return "history-" + selfId;
}

function activateArchive() {
    if (!selfId || initialized.has(selfId)) return;
    initialized.add(selfId);
    const legacy = Storage.get<LoggedEntry[]>("loggedMessages", []);
    if (Array.isArray(legacy) && legacy.length && !Storage.get("legacyOwner", "")) {
        Storage.set(archiveKey(), legacy as unknown as Equicord.Json);
        Storage.set("legacyOwner", selfId);
        Storage.set("loggedMessages", []);
    }
    if (settings.store.clearLogsOnRestart) saveLogs([]);
    else if (settings.store.timeBasedCleanupMinutes > 0) saveLogs(getLogs());
}

function archivedVersions(id: string, logs = getLogs()) {
    return logs.filter(e => e.id === id && e.kind === "edited").map(e => {
        if (e.before !== undefined && e.after !== undefined) return e;
        const i = e.content.indexOf(" -> ");
        return { ...e, before: i < 0 ? e.content : e.content.slice(0, i), after: i < 0 ? undefined : e.content.slice(i + 4) };
    });
}

// A cached channel can open without a new history page. Record the rows Phoenix
// actually renders so an archived deletion left in its disk cache cannot hide a gap.
const renderedRows = new Map<string, Set<string>>();
const restored = new Map<string, LoggedEntry[]>();
const expanded = new Set<string>();

function archivedAuthor(entry: LoggedEntry | CachedMessage) {
    const id = entry.authorId;
    const imported = "imported" in entry && entry.imported;
    const guild = entry.guildId && !imported ? GuildStore.getGuild(entry.guildId) : undefined;
    const member = id && guild?.members?.find((m: any) => (m.user?.id ?? m.user_id) === id);
    const avatar = id && !imported
        ? reactorAvatar({ id, username: entry.author, global_name: member?.nick ?? entry.displayName ?? undefined, avatar: entry.avatar ?? undefined }, 40)
        : { type: "avatar" as const, name: entry.author, size: 40 };
    let color = "theme:text-default";
    let position = -1;
    if (Array.isArray(member?.roles) && Array.isArray(guild?.roles)) {
        for (const role of guild.roles) {
            const value = role.colors?.primary_color || role.color;
            if (!member.roles.includes(role.id) || role.position <= position || !Number.isInteger(value) || value <= 0 || value > 0xffffff) continue;
            color = "#" + value.toString(16).padStart(6, "0");
            position = role.position;
        }
    }
    return { avatar, name: avatar.name, color };
}

function registerRestoredRows() {
    registerHistoryAccessory("MessageLogger", "afterMessage");
    registerHistoryAccessory("MessageLoggerLeading", "beforeMessage");
}

function registerHistoryAccessory(key: string, position: "beforeMessage" | "afterMessage") {
    addMessageAccessory(key, ({ channelId, messageId }) => {
        if (position === "afterMessage" && settings.store.saveMessages && messageId !== localAnchor?.id) {
            let seen = renderedRows.get(channelId);
            if (!seen) {
                if (renderedRows.size >= 16) renderedRows.delete(renderedRows.keys().next().value!);
                renderedRows.set(channelId, seen = new Set());
            }
            if (!seen.has(messageId)) {
                if (seen.size >= 500) seen.delete(seen.values().next().value!);
                seen.add(messageId);
                schedulePage(channelId);
            }
        }
        const rows = restored.get(messageId);
        if (!rows || rows[0]?.channelId !== channelId || !settings.store.logDeletes) return null;
        const visible = rows.filter(entry => (BigInt(entry.id) < BigInt(messageId)) === (position === "beforeMessage"));
        if (!visible.length) return null;
        const rowsById = new Map(rows.map(row => [row.id, row]));
        const messages = visible.map((entry, index): Equicord.UiNode => {
            const toggle = "toggle:" + messageId + ":" + entry.id;
            if (settings.store.collapseDeleted && !expanded.has(entry.id)) {
                return { type: "button", id: toggle, label: t("Deleted message · Show"), variant: "secondary", action: toggle };
            }
            const details = "details:" + messageId + ":" + entry.id;
            const author = archivedAuthor(entry);
            const previous = visible[index - 1];
            const grouped = previous && entry.authorId && previous.authorId === entry.authorId && !entry.replyTo
                && entry.timestamp && previous.timestamp && entry.timestamp - previous.timestamp < 5 * 60_000;
            const time = formatTimestamp(entry.timestamp ?? entry.at).slice(-5);
            const text = messageBody(entry.content || t("(attachment)"),
                settings.store.deleteStyle === "text" ? "theme:text-danger" : "theme:text-default", 16);
            const line: Equicord.UiNode[] = [];
            if (!grouped || compactHistory) line.push({
                type: "row", gap: 7, height: 20, children: [
                    { type: "text", text: author.name, size: 15, weight: 600, color: author.color },
                    { type: "text", text: time, size: 12, color: "theme:text-muted" },
                ],
            });
            line.push(text);
            if (settings.store.collapseDeleted) {
                line.push({ type: "button", id: toggle, label: t("Collapse"), action: toggle, size: "small", variant: "secondary" });
            }
            const body: Equicord.UiNode = {
                type: "row", align: "start", gap: 12, action: details,
                children: [
                    ...(!compactHistory ? [grouped ? { type: "stack" as const, width: 40, children: [] } : author.avatar] : []),
                    { type: "stack", gap: 0, flexGrow: 1, children: line },
                ],
            };
            const rows: Equicord.UiNode[] = [];
            if (entry.replyTo && !entry.imported) {
                const parent = rowsById.get(entry.replyTo) ?? cache.get(entry.replyTo);
                const live = parent ? undefined : MessageStore.getMessage(channelId, entry.replyTo);
                const profile = parent ? archivedAuthor(parent) : undefined;
                const name = profile?.name ?? live?.author?.global_name ?? live?.author?.username;
                const preview: string | undefined = parent?.content ?? live?.content;
                const avatar = profile?.avatar ?? (live?.author?.id ? reactorAvatar(live.author, 16) : undefined);
                const deleted = rowsById.has(entry.replyTo) || (parent && "deleted" in parent && parent.deleted);
                if (name && preview) rows.push({
                    type: "row", gap: 5, children: [
                        ...(!compactHistory ? [{
                            type: "row" as const, width: 47, justify: "end" as const, children: [
                                { type: "stack" as const, width: 28, height: 10, borderTop: true, borderLeft: true, borderColor: "theme:border-strong", children: [] },
                            ],
                        }] : []),
                        ...(avatar ? [{ ...avatar, size: 16 }] : []),
                        { type: "text", text: name, size: 14, weight: 600, color: profile?.color ?? "theme:text-default" },
                        { type: "text", text: preview.replace(/\|\|[\s\S]*?\|\|/g, "•••").split("\n")[0].slice(0, 64), size: 14,
                            color: deleted ? "theme:text-danger" : "theme:text-muted" },
                    ],
                });
            }
            rows.push(body);
            return { type: "stack", gap: 0, paddingX: 12, paddingY: grouped ? 0 : 5,
                background: settings.store.deleteStyle === "overlay" ? "theme:deleted" : undefined, children: rows };
        });
        return { type: "stack", gap: 0, children: messages };
    }, position, event => {
        const [action, anchor, id] = (event.action ?? "").split(":");
        const row = restored.get(anchor)?.find(e => e.id === id);
        if (!row) return;
        if (action === "details") openLogsModal("message:" + id);
        if (action === "toggle") {
            if (!expanded.delete(id)) expanded.add(id);
            refreshMessageAccessories(anchor);
        }
    });
    cleanups.push(() => removeMessageAccessory(key));
}
const pendingPages = new Map<string, ReturnType<typeof setTimeout>>();

// An empty history has no message view to host accessories. Only the selected
// channel may own this ephemeral, client-only row. Its contents never enter the archive.
let localAnchor: { channelId: string; id: string } | undefined;

function removeLocalAnchor() {
    if (!localAnchor) return;
    const { channelId, id } = localAnchor;
    try {
        equicord.gateway.dispatch("MESSAGE_DELETE", { id, channel_id: channelId, __equicordLoggerCleanup: true });
    } catch {
        // The gateway can already be offline during plugin shutdown.
        updateMessage(channelId, id, { __equicordHidden: true });
    }
    restored.delete(id);
    localAnchor = undefined;
}

let mountingChannel: string | undefined;
let mountTimer: ReturnType<typeof setTimeout> | undefined;

function restoreSelection(channelId?: string | null) {
    if (mountTimer !== undefined) clearTimeout(mountTimer);
    mountTimer = undefined;
    mountingChannel = undefined;
    if (!channelId || !selfId || !settings.store.saveMessages) return;
    // The page hook runs *before* Phoenix applies its history. A create sent
    // during that first mount can be replaced by the incoming page while the
    // plugin still considers the ID restored. Coalesce all initial events.
    mountingChannel = channelId;
    mountTimer = setTimeout(() => {
        mountTimer = undefined;
        mountingChannel = undefined;
        if (getActiveChannelId() !== channelId || !settings.store.saveMessages) return;
        restorePage(channelId, true);
    }, 1500);
}

function schedulePage(channelId: string) {
    if (!selfId || !channelId) return;
    const timer = pendingPages.get(channelId);
    if (timer !== undefined) clearTimeout(timer);
    pendingPages.set(channelId, setTimeout(() => {
        pendingPages.delete(channelId);
        restorePage(channelId);
    }, 80));
}

// Only restore messages captured on this account. Imported JSON must never supply
// a user or a message ID to the native client. No REST request is made here.
const nativeHistory = new Map<string, string>();
const loadedPages = new Set<string>();

function removeNativeHistory(id: string) {
    const channelId = nativeHistory.get(id);
    if (!channelId) return;
    nativeHistory.delete(id);
    renderedRows.get(channelId)?.delete(id);
    cache.delete(id);
    updateMessage(channelId, id, { __equicordClearMessageLogger: true });
    try {
        equicord.gateway.dispatch("MESSAGE_DELETE", { id, channel_id: channelId, __equicordLoggerCleanup: true });
    } catch {
        updateMessage(channelId, id, { __equicordHidden: true });
    }
}

function restoreNativeMessage(log: LoggedEntry, group: LoggedEntry[]) {
    if (nativeHistory.has(log.id)) return true;
    if (log.imported || !log.authorId || !log.content || !/^\d{17,20}$/.test(log.id)
        || !/^\d{17,20}$/.test(log.authorId) || !log.timestamp) return false;
    const { channelId, id } = log;
    const user = UserStore.getUser(log.authorId);
    const self = UserStore.getCurrentUser();
    const profile = user ?? (self?.id === log.authorId ? self : undefined);
    const original = log.replyTo && (cache.get(log.replyTo) ?? MessageStore.getMessage(channelId, log.replyTo));
    const reference = log.replyTo ? { message_id: log.replyTo, channel_id: channelId, guild_id: log.guildId } : undefined;
    const versions = settings.store.logEdits ? archivedVersions(id, group) : [];
    const message = {
        id, channel_id: channelId, guild_id: log.guildId,
        author: {
            id: log.authorId, username: profile?.username ?? log.author,
            global_name: log.displayName ?? profile?.globalName ?? null,
            avatar: log.avatar ?? profile?.avatar ?? null,
            discriminator: "0",
        },
        type: reference ? 19 : 0, message_reference: reference,
        referenced_message: original && "authorId" in original ? {
            id: log.replyTo, channel_id: channelId, content: original.content,
            timestamp: new Date(original.timestamp).toISOString(), type: 0,
            author: { id: original.authorId, username: original.author, avatar: original.avatar ?? null, discriminator: "0" },
            attachments: [], embeds: [], mentions: [], mention_roles: [], pinned: false, tts: false, mention_everyone: false,
        } : original || undefined,
        content: log.content, timestamp: new Date(log.timestamp).toISOString(),
        edited_timestamp: versions.length ? new Date(versions[versions.length - 1].at).toISOString() : null,
        attachments: [], embeds: [], components: [], mentions: [], mention_roles: [],
        pinned: false, tts: false, mention_everyone: false, flags: 1 << 12, // suppress notifications
    };
    try {
        equicord.gateway.dispatch("MESSAGE_CREATE", message);
    } catch {
        return false;
    }
    nativeHistory.set(id, channelId);
    // Suppress notification delivery during creation, then restore the original badge.
    if (!log.silent) {
        try {
            equicord.gateway.dispatch("MESSAGE_UPDATE", { id, channel_id: channelId, flags: 0 });
        } catch { /* Keep the silent badge if the local update is unavailable. */ }
    }
    const entry = getOrHydrateCached(channelId, id, log.guildId);
    Object.assign(entry, {
        content: log.content, authorId: log.authorId, author: log.author, timestamp: log.timestamp,
        avatar: message.author.avatar, displayName: message.author.global_name, deleted: true, replyTo: log.replyTo,
        previewDeleted: Boolean(log.replyTo && cache.get(log.replyTo)?.deleted),
        firstEditTimestamp: versions[0]?.at ?? log.timestamp,
        history: versions.map(v => ({ content: v.before!, timestamp: v.at })),
    });
    syncRowVisuals(entry);
    return true;
}

function restorePage(channelId: string, retry = false) {
    if (mountingChannel === channelId) return;
    const logs = settings.store.saveMessages ? getLogs().filter(e => e.channelId === channelId) : [];
    const deletions = new Set(logs.filter(log => log.kind === "deleted").map(log => log.id));
    const groups = new Map<string, LoggedEntry[]>();
    for (const log of logs) {
        const group = groups.get(log.id) ?? [];
        group.push(log);
        groups.set(log.id, group);
    }
    const live = MessageStore.getMessages(channelId, 500);
    const rendered = renderedRows.get(channelId);
    // Channel selection can fire before the first history page. An empty cache
    // is not evidence that the channel has no newer messages.
    const lastId = ChannelStore.getChannel(channelId)?.last_message_id;
    const knownLast = typeof lastId === "string" && /^\d+$/.test(lastId);
    if (!live.length && !rendered?.size && !loadedPages.has(channelId) && !(retry && knownLast)) return;
    const candidates = new Set(live.map(m => String(m.id)));
    for (const id of rendered ?? []) candidates.add(id);
    for (const [id, channel] of nativeHistory) if (channel === channelId) candidates.add(id);
    // Phoenix can paint persisted messages before replacing them with fetched
    // history. A previous render is an anchor hint, not proof a deletion survived.
    const ids = [...candidates].filter(id => id !== localAnchor?.id && /^\d+$/.test(id)
        && (!deletions.has(id) || nativeHistory.has(id) || cache.get(id)?.deleted))
        .sort((a, b) => a.length - b.length || (a < b ? -1 : a > b ? 1 : 0));
    for (const [anchor, group] of restored) {
        if (group[0]?.channelId !== channelId) continue;
        restored.delete(anchor);
        refreshMessageAccessories(anchor);
    }
    if (settings.store.logDeletes && (channelId === getActiveChannelId() || rendered?.size)) {
        const present = new Set(ids);
        const missing = logs.filter(log => log.kind === "deleted" && !present.has(log.id));
        missing.sort((a, b) => a.id.length - b.id.length || a.id.localeCompare(b.id));
        // Phoenix appends local creates even if the snowflake predates the page.
        // Only replay the chronological tail. Place gaps at their anchors below.
        const pageEnd = ids.length ? BigInt(ids[ids.length - 1]) : 0n;
        // Discord can leave last_message_id pointing at a deleted message.
        // A tombstone is not a live row and must not block the whole saved tail.
        const newest = knownLast && !deletions.has(lastId) && BigInt(lastId) > pageEnd ? BigInt(lastId) : pageEnd;
        for (const log of missing.slice(-48)) {
            if (!/^\d+$/.test(log.id) || BigInt(log.id) <= newest) continue;
            if (restoreNativeMessage(log, groups.get(log.id)!)) ids.push(log.id);
        }
        ids.sort((a, b) => a.length - b.length || (a < b ? -1 : a > b ? 1 : 0));
    }
    if (!ids.length && knownLast && !deletions.has(lastId)) return;
    const emptyHistory = !ids.length && settings.store.logDeletes && deletions.size > 0 && channelId === getActiveChannelId();
    if (localAnchor?.channelId === channelId && !emptyHistory) removeLocalAnchor();
    if (emptyHistory) {
        if (localAnchor && localAnchor.channelId !== channelId) removeLocalAnchor();
        if (!localAnchor) {
            const row = equicord.messages.sendBotMessage(channelId, { content: t("Message Logs"), flags: EPHEMERAL });
            localAnchor = { channelId, id: row.id };
        }
        ids.push(localAnchor.id);
    }
    if (!ids.length) return;
    for (const message of live) {
        const target = replyTarget(message);
        if (!target) continue;
        const reply = getOrHydrateCached(channelId, message.id);
        reply.replyTo = target;
        const original = cache.get(target);
        const highlight = Boolean(original?.deleted ?? (settings.store.logDeletes && deletions.has(target))) && !original?.highlightHidden;
        if (reply.previewDeleted !== highlight) {
            reply.previewDeleted = highlight;
            syncRowVisuals(reply);
        }
    }
    const present = new Set(ids);
    const seen = new Set<string>();
    for (const log of logs) {
        if (!/^\d+$/.test(log.id) || seen.has(log.id)) continue;
        if (present.has(log.id)) {
            seen.add(log.id);
            const entry = getOrHydrateCached(channelId, log.id, log.guildId);
            if (entry.history.length === 0) {
                const versions = settings.store.logEdits ? archivedVersions(log.id, groups.get(log.id)) : [];
                entry.history = versions.map(v => ({ content: v.before!, timestamp: v.at }));
                if (versions.length) entry.firstEditTimestamp = versions[0].timestamp ?? entry.timestamp;
            }
            if (settings.store.logDeletes && deletions.has(log.id)) entry.deleted = true;
            if (doesHaveHistory(entry)) syncRowVisuals(entry);
            continue;
        }
        if (log.kind !== "deleted") continue;
        seen.add(log.id);
        const value = BigInt(log.id);
        let low = 0;
        let high = ids.length;
        while (low < high) {
            const mid = (low + high) >>> 1;
            if (BigInt(ids[mid]) < value) low = mid + 1;
            else high = mid;
        }
        // A deletion older than the first loaded row belongs above that row.
        const anchor = ids[Math.max(0, low - 1)];
        if (low === ids.length && !rendered?.has(anchor) && channelId !== getActiveChannelId()) continue;
        const rows = restored.get(anchor) ?? [];
        rows.push(log);
        restored.set(anchor, rows);
    }
    for (const [anchor, rows] of restored) {
        if (rows[0]?.channelId !== channelId) continue;
        rows.sort((a, b) => BigInt(a.id) < BigInt(b.id) ? -1 : 1);
        refreshMessageAccessories(anchor);
    }
}

function resetPages() {
    removeLocalAnchor();
    for (const id of nativeHistory.keys()) removeNativeHistory(id);
    for (const timer of pendingPages.values()) clearTimeout(timer);
    pendingPages.clear();
    if (mountTimer !== undefined) clearTimeout(mountTimer);
    mountTimer = undefined;
    mountingChannel = undefined;
    renderedRows.clear();
    loadedPages.clear();
    restored.clear();
    expanded.clear();
}

// Batch gateway bursts into one write after the synchronous before-event hook returns.
let pendingLogs: LoggedEntry[] | undefined;
let writeTimer: ReturnType<typeof setTimeout> | undefined;

function flushLogs() {
    if (writeTimer !== undefined) clearTimeout(writeTimer);
    writeTimer = undefined;
    if (pendingLogs && selfId) Storage.set(archiveKey(), pendingLogs as unknown as Equicord.Json);
    pendingLogs = undefined;
}

function getLogs(): LoggedEntry[] {
    if (pendingLogs) return pendingLogs;
    if (!selfId) return [];
    const logs = Storage.get<LoggedEntry[]>(archiveKey(), []);
    return Array.isArray(logs) ? logs : [];
}

function saveLogs(logs: LoggedEntry[]): void {
    const limit = Math.max(0, Math.floor(settings.store.messageLimit));
    let next = logs;

    const cleanupMins = Number(settings.store.timeBasedCleanupMinutes) || 0;
    if (cleanupMins > 0) {
        const cutoff = Date.now() - cleanupMins * 60_000;
        const activeCh = getActiveChannelId();
        next = next.filter(e =>
            !e.guildId
            || (settings.store.preserveCurrentChannel && activeCh && e.channelId === activeCh)
            || e.at >= cutoff,
        );
    }

    if (limit > 0 && next.length > limit) {
        next = next.slice(-limit);
    }
    if (!selfId) return;
    pendingLogs = next;
    writeTimer ??= setTimeout(flushLogs, 0);
    if (nativeHistory.size) {
        const keptIds = new Set(next.filter(row => row.kind === "deleted").map(row => row.id));
        for (const id of nativeHistory.keys()) if (!keptIds.has(id)) removeNativeHistory(id);
    }
    if (!restored.size) return;
    const kept = new Set(next.map(logKey));
    for (const [anchor, rows] of restored) {
        const remaining = rows.filter(e => kept.has(logKey(e)));
        if (remaining.length === rows.length) continue;
        if (remaining.length) restored.set(anchor, remaining);
        else if (anchor === localAnchor?.id) removeLocalAnchor();
        else restored.delete(anchor);
        refreshMessageAccessories(anchor);
    }
}

function filterAllowedAttachments(attachments: LoggedAttachment[]): LoggedAttachment[] {
    if (!settings.store.saveImages || !attachments.length) return [];
    const maxBytes = Math.max(0, Number(settings.store.attachmentSizeLimitInMegabytes) || 0) * 1024 * 1024;
    const allowedExts = new Set(
        String(settings.store.attachmentFileExtensions || "")
            .split(",")
            .map(s => s.trim().toLowerCase())
            .filter(ext => ext && !BLOCKED_EXTS.has(ext)),
    );
    return attachments.filter(att => {
        if (maxBytes > 0 && typeof att.size === "number" && att.size > maxBytes) return false;
        const dot = att.filename.lastIndexOf(".");
        const ext = dot >= 0 ? att.filename.slice(dot + 1).toLowerCase() : "";
        return ext !== "" && allowedExts.has(ext);
    });
}

function embedFlags(embeds: unknown) {
    if (!Array.isArray(embeds) || !embeds.length) return {};
    return {
        hasEmbeds: true,
        hasEmbedImage: embeds.some(e => e?.image || e?.thumbnail) || undefined,
        hasEmbedVideo: embeds.some(e => e?.video) || undefined,
    };
}

function confirmRemoval(messageId: string) {
    const account = selfId;
    confirmAction({
        title: t("Permanently remove message history?"),
        body: t("Delete all saved versions of this message from this device?"),
        confirmText: t("Remove"),
        onConfirm() { if (account === selfId) removePermanentLog(messageId); },
    });
}

function removePermanentLog(messageId: string): void {
    const logs = getLogs();
    const next = logs.filter(e => e.id !== messageId);
    if (next.length !== logs.length) saveLogs(next);
    const entry = cache.get(messageId);
    if (entry && doesHaveHistory(entry)) clearMessageHistory(entry);
}

function files(operation: Parameters<NonNullable<typeof equicord.native.messageLoggerFiles>>[1], url?: string) {
    const limit = settings.store.attachmentSizeLimitInMegabytes * 1024 * 1024;
    if (!selfId || !equicord.native.messageLoggerFiles?.(selfId, operation, url, limit)) {
        showToast?.(t("Message Logger storage is unavailable."), "warning");
    }
}

function recordLog(entry: CachedMessage, kind: LoggedEntry["kind"], after?: string) {
    const ghostPing = kind === "deleted" && entry.mentionsMe && entry.authorId !== selfId;
    if (ghostPing) showNotification({ title: t("Ghost ping"), body: t("{0} deleted a message mentioning you.", entry.author) });
    if (!settings.store.saveMessages || !selfId) return;
    const logs = pendingLogs ?? [...getLogs()];
    if (kind === "deleted" && logs.some(e => e.id === entry.id && e.kind === kind)) return;
    const attachments = entry.attachments.filter(a => !entry.deletedAttachmentIds.has(String(a.id))).map(a => ({
        filename: String(a.filename ?? ""), url: a.url, contentType: a.content_type, size: a.size,
    }));
    if (kind === "deleted" && settings.store.logDeletedAttachments) {
        for (const file of filterAllowedAttachments(attachments)) {
            if (file.url) files("save", file.url);
        }
    }
    logs.push({
        id: entry.id, channelId: entry.channelId, guildId: entry.guildId,
        channelName: ChannelStore.getChannel(entry.channelId)?.name ?? undefined,
        guildName: entry.guildId ? GuildStore.getGuild(entry.guildId)?.name : undefined,
        authorId: entry.authorId, author: entry.author, timestamp: entry.timestamp,
        silent: Boolean(entry.flags & (1 << 12)),
        avatar: entry.avatar, displayName: entry.displayName, replyTo: entry.replyTo,
        kind, ghostPing, at: Date.now(), ...entry.embedFlags,
        ...(attachments.length && settings.store.logDeletedAttachments ? { attachments } : {}),
        ...(after === undefined ? { content: entry.content } : {
            content: entry.content + " -> " + after, before: entry.content, after,
        }),
    });
    saveLogs(logs);
}

function doesMentionMe(data: Record<string, any>): boolean {
    const myId = getSelfId();
    if (!myId) return false;
    if (data?.author?.id === myId) return false;
    if (data?.mention_everyone) return true;
    if (Array.isArray(data?.mentions) && data.mentions.some((u: any) => String(u?.id ?? u) === myId)) {
        return true;
    }
    const content = typeof data?.content === "string" ? data.content : "";
    return content.includes(`<@${myId}>`) || content.includes(`<@!${myId}>`);
}

function openLogsModal(filter?: LogFilter): void {
    openViewer({
        options: settings.store, accountId: () => selfId, getLogs, saveLogs,
        archivedVersions, files, handleImportLogs, openHistoryModal,
    }, filter);
}

async function handleImportLogs(): Promise<void> {
    try {
        const account = selfId;
        if (!account) return;
        const raw = await pickJson();
        if (account !== selfId) return;
        if (!raw) return;
        const parsed = JSON.parse(raw);
        const incoming: any[] = Array.isArray(parsed)
            ? parsed
            : Array.isArray(parsed?.messages)
                ? parsed.messages
                : [];
        if (!incoming.length) {
            showToast?.(t("No log entries found in selected JSON file."), "warning");
            return;
        }
        const existing = [...getLogs()];
        const existingKeys = new Set(existing.map(logKey));
        let imported = 0;
        for (const item of incoming) {
            const msg = item?.message ?? item;
            const id = String(msg?.id ?? item?.message_id ?? "");
            if (!id || !(msg?.channelId ?? msg?.channel_id) || (Number(msg?.flags) & EPHEMERAL)) continue;
            const entry: LoggedEntry = {
                id,
                channelId: String(msg?.channelId ?? msg?.channel_id ?? ""),
                guildId: msg?.guildId ?? msg?.guild_id,
                imported: true,
                authorId: msg?.authorId ?? msg?.author?.id,
                author: typeof msg?.author === "string" ? msg.author : String(msg?.author?.username ?? "unknown"),
                content: String(msg?.content ?? ""),
                kind: msg.kind === "edited" || item?.status === "EDITED" || (msg.deleted === false && msg.editHistory?.length) ? "edited" : "deleted",
                ...embedFlags(msg?.embeds),
                ...(msg?.hasEmbeds === true && { hasEmbeds: true, hasEmbedImage: msg.hasEmbedImage === true, hasEmbedVideo: msg.hasEmbedVideo === true }),
                at: typeof msg.at === "number" ? msg.at : Date.parse(msg.edited_timestamp ?? msg.timestamp) || 0,
                timestamp: typeof msg.timestamp === "number" ? msg.timestamp : Date.parse(msg.timestamp) || undefined,
                ghostPing: msg.ghostPing === true || msg.ghostPinged === true || item.ghostPinged === true,
                before: typeof msg.before === "string" ? msg.before : undefined,
                after: typeof msg.after === "string" ? msg.after : undefined,
                attachments: Array.isArray(msg.attachments)
                    ? msg.attachments.filter((a: LoggedAttachment) => typeof a?.filename === "string").map((a: Record<string, unknown>) => ({
                        filename: a.filename,
                        contentType: typeof a.contentType === "string" ? a.contentType : String(a.content_type ?? ""),
                        url: typeof a.url === "string" ? a.url : undefined,
                        size: typeof a.size === "number" ? a.size : undefined,
                    })) : undefined,
            };
            const versions = Array.isArray(msg.editHistory) ? msg.editHistory : [];
            const records: LoggedEntry[] = [];
            for (let i = 0; i < versions.length; i++) {
                const version = versions[i];
                const before = version?.content;
                const after = versions[i + 1]?.content ?? entry.content;
                if (typeof before !== "string" || typeof after !== "string" || before === after) continue;
                records.push({
                    ...entry, kind: "edited", ghostPing: false, before, after, content: before + " -> " + after,
                    at: typeof version.timestamp === "number" ? version.timestamp : Date.parse(version.timestamp) || entry.at,
                });
            }
            if (!records.length || entry.kind === "deleted") records.push(entry);
            for (const record of records) {
                const key = logKey(record);
                if (existingKeys.has(key)) continue;
                existing.push(record);
                existingKeys.add(key);
                imported++;
            }
        }
        saveLogs(existing.sort((a, b) => a.at - b.at));
        showToast?.(t("Imported {0} message log(s).", imported), "success");
    } catch {
        showToast?.(t("Failed to import logs: invalid JSON file."), "danger");
    }
}

async function handleExportLogs(): Promise<void> {
    const logs = getLogs();
    const payload = JSON.stringify(logs, null, 2);
    try {
        const saved = await saveJson("message-logger-logs.json", payload);
        if (saved) {
            showToast?.(t("Exported {0} log(s) to JSON file.", logs.length), "success");
            return;
        }
    } catch {
        showToast?.(t("Could not export logs."), "danger");
    }
}

function buildSubmenu(scopes: readonly ("server" | "channel" | "user")[], includeMessageActions = false, context?: Equicord.ContextMenuContext): Equicord.ContextMenuChildItem[] {
    const items: Equicord.ContextMenuChildItem[] = [
        {
            id: "mle-open-logs",
            label: t("Open Logs"),
            onClick() {
                openLogsModal("");
            },
        },
    ];
    if (scopes.includes("user")) {
        items.push({
            id: "mle-open-user-logs",
            label: t("Open Logs For User"),
            requires: "user",
            onClick(event) {
                openLogsModal(event.userId ? `user:${event.userId}` : "");
            },
        });
    }
    if (scopes.includes("server")) {
        items.push({
            id: "mle-open-server-logs",
            label: t("Open Logs For Server"),
            requires: "guild",
            onClick(event) {
                openLogsModal(event.guildId ? `server:${event.guildId}` : "");
            },
        });
    }
    if (scopes.includes("channel")) {
        items.push({
            id: "mle-open-channel-logs",
            label: t("Open Logs For Channel"),
            requires: "channel",
            onClick(event) {
                openLogsModal(event.channelId ? `channel:${event.channelId}` : "");
            },
        });
    }

    items.push({ type: "separator" });

    if (scopes.includes("user")) {
        items.push(
            {
                id: "mle-blacklist-user",
                label: listLabel("blacklistedIds", "User", context?.userId),
                requires: "user",
                onClick(event) {
                    if (!event.userId) return;
                    toggleListId("blacklistedIds", event.userId);
                },
            },
            {
                id: "mle-whitelist-user",
                label: listLabel("whitelistedIds", "User", context?.userId),
                requires: "user",
                onClick(event) {
                    if (!event.userId) return;
                    toggleListId("whitelistedIds", event.userId);
                },
            },
        );
    }
    if (scopes.includes("server")) {
        items.push(
            {
                id: "mle-blacklist-server",
                label: listLabel("blacklistedIds", "Server", context?.guildId),
                requires: "guild",
                onClick(event) {
                    if (!event.guildId) return;
                    toggleListId("blacklistedIds", event.guildId);
                },
            },
            {
                id: "mle-whitelist-server",
                label: listLabel("whitelistedIds", "Server", context?.guildId),
                requires: "guild",
                onClick(event) {
                    if (!event.guildId) return;
                    toggleListId("whitelistedIds", event.guildId);
                },
            },
        );
    }
    if (scopes.includes("channel")) {
        items.push(
            {
                id: "mle-blacklist-channel",
                label: listLabel("blacklistedIds", "Channel", context?.channelId),
                requires: "channel",
                onClick(event) {
                    if (!event.channelId) return;
                    toggleListId("blacklistedIds", event.channelId);
                },
            },
            {
                id: "mle-whitelist-channel",
                label: listLabel("whitelistedIds", "Channel", context?.channelId),
                requires: "channel",
                onClick(event) {
                    if (!event.channelId) return;
                    toggleListId("whitelistedIds", event.channelId);
                },
            },
        );
    }

    if (includeMessageActions) {
        const entry = context?.messageId ? cache.get(context.messageId) : undefined;
        if (entry?.history.length) {
            items.push({
                id: "ml-view-edits", label: t("View edit history"), requires: "message-edits",
                onClick() { openHistoryModal(entry); },
            });
            if (settings.store.showEditDiffs) items.push({
                id: "ml-toggle-diff",
                label: disabledDiffMessages.has(entry.id) ? t("Show differences") : t("Hide differences"),
                requires: "message-diff",
                onClick() {
                    if (!disabledDiffMessages.delete(entry.id)) disabledDiffMessages.add(entry.id);
                    syncRowVisuals(entry);
                },
            });
        }
        if (entry?.deleted) items.push({
            id: "ml-toggle-style", label: entry.highlightHidden ? t("Show deleted highlight") : t("Hide deleted highlight"),
            requires: "message-deleted",
            onClick() {
                entry.highlightHidden = !entry.highlightHidden;
                syncRowVisuals(entry);
                syncReplyPreviews(entry);
            },
        });
        if (entry && doesHaveHistory(entry) && !settings.store.permanentlyRemoveLogByDefault) items.push({
            id: "ml-remove-history", label: t("Clear history in chat"), requires: "message-history",
            onClick() { clearMessageHistory(entry); },
        });
        items.push(
            { type: "separator" },
            {
                id: "mle-remove-message",
                label: context?.messageId && cache.get(context.messageId)?.deleted
                    ? t("Remove Message (Permanent)")
                    : t("Remove Message History (Permanent)"),
                danger: true,
                requires: "message-history",
                onClick({ messageId }) {
                    if (!messageId) return;
                    confirmRemoval(messageId);
                },
            },
        );
        const msg = context?.channelId && context.messageId ? MessageStore.getMessage(context.channelId, context.messageId) : undefined;
        const ownLiveMessage = context?.messageId && !cache.get(context.messageId)?.deleted && msg?.author?.id && msg.author.id === UserStore.getCurrentUser()?.id;
        if (settings.store.hideMessageFromMessageLoggers && ownLiveMessage) {
            items.push({
                id: "mle-hide-from-loggers",
                label: t("Delete and Replace Message"),
                danger: true,
                requires: "message",
                onClick({ channelId, messageId }) {
                    if (!channelId || !messageId) return;
                    const owner = getSelfId();
                    const content = settings.store.hideMessageFromMessageLoggersDeletedMessage.trim();
                    if (!owner || !content) return;
                    confirmAction({
                        title: t("Delete and replace this message?"),
                        body: t("This deletes the original and sends a new message. Other people may retain copies. Replacement: {0}", content),
                        confirmText: t("Delete and replace"),
                        async onConfirm() {
                            if (owner !== getSelfId() || MessageStore.getMessage(channelId, messageId)?.author?.id !== owner) return;
                            try {
                                await RestAPI.del({ url: "/channels/" + channelId + "/messages/" + messageId });
                            } catch {
                                showToast?.(t("Could not delete the original message."), "danger");
                                return;
                            }
                            if (owner !== getSelfId()) return;
                            try {
                                await RestAPI.post({
                                    url: "/channels/" + channelId + "/messages",
                                    body: { content, tts: false, nonce: messageId, allowed_mentions: { parse: [] } },
                                });
                            } catch {
                                showToast?.(t("Original deleted. Could not send the replacement."), "danger");
                            }
                        },
                    });
                },
            });
        }
    }
    return items;
}

function openExceptions() {
    let query = "";
    const render = (): Equicord.UiNode => {
        const children: Equicord.UiNode[] = [
            { type: "text", text: t("Search by name or paste a user, channel or server ID. Exclusions take priority."), color: "theme:text-muted" },
            { type: "input", id: "ml-search", action: "search", placeholder: t("Name or ID"), value: query },
        ];
        for (const list of ["whitelistedIds", "blacklistedIds"] as const) {
            const label = list === "whitelistedIds" ? t("Always log") : t("Never log");
            const ids = parseIdSet(settings.store[list]);
            children.push({ type: "heading", title: label + " (" + ids.size + ")" });
            if (/^\d{1,20}$/.test(query) && !ids.has(query)) {
                children.push({ type: "button", id: "add-" + list, label: label + " " + query, action: list + ":" + query });
            }
            for (const id of ids) {
                const name = UserStore.getUser(id)?.username ?? ChannelStore.getChannel(id)?.name ?? GuildStore.getGuild(id)?.name;
                const text = name ? name + " (" + id + ")" : id;
                if (!text.toLowerCase().includes(query.toLowerCase())) continue;
                children.push({ type: "row", children: [
                    { type: "text", text },
                    { type: "button", id: list + "-" + id, label: t("Remove"), variant: "secondary", action: list + ":" + id },
                ] });
            }
        }
        return { type: "stack", gap: 12, children };
    };
    const modal = openModal({
        title: t("Logging exceptions"),
        body: render(),
        onAction(action, value) {
            const [list, id] = action.split(":");
            if (action === "search") query = String(value ?? "").trim();
            else if ((list === "whitelistedIds" || list === "blacklistedIds") && id) toggleListId(list, id);
            modal.update({ body: render() });
        },
    });
}

definePlugin({
    name: "MessageLogger",
    description: t("View deleted messages, edit history and ghost pings in chat and a searchable local archive."),
    authors: [Devs.Aria, EquicordDevs.keircn, Devs.rushii, Devs.Ven, Devs.AutumnVN, Devs.Nickyux, Devs.Kyuuhachi, Devs.sadan, EquicordDevs.justjxke, Devs.f3tch, EquicordDevs.benjii],
    isVencord: true,
    isModified: true,
    tags: ["Chat", "Utility"],
    settings,

    toolboxActions: {
        "Message Logger"() {
            openLogsModal();
        },
    },

    headerBarButton: {
        icon: "icons/PaperClock.svg",
        render: () => settings.store.ShowLogsButton ? {
            icon: "icons/PaperClock.svg",
            label: t("Message Logs"),
            tooltip: t("Open Logs"),
            onClick() {
                openLogsModal();
            },
        } : null,
    },

    contextMenus: {
        "channel-context": (children, context) => {
            children.push([{ id: "message-logger", label: t("Message Logger"), children: buildSubmenu(["server", "channel"], false, context) }]);
        },
        "thread-context": (children, context) => {
            children.push([{ id: "message-logger", label: t("Message Logger"), children: buildSubmenu(["server", "channel"], false, context) }]);
        },
        "guild-context": (children, context) => {
            children.push([{ id: "message-logger", label: t("Message Logger"), children: buildSubmenu(["server"], false, context) }]);
        },
        "user-context": (children, context) => {
            children.push([{ id: "message-logger", label: t("Message Logger"), children: buildSubmenu(["user"], false, context) }]);
        },
        "gdm-context": (children, context) => {
            children.push([{ id: "message-logger", label: t("Message Logger"), children: buildSubmenu(["channel"], false, context) }]);
        },
        message: (children, context) => {
            children.push([{ id: "message-logger", label: t("Message Logger"), children: buildSubmenu(["user", "channel"], true, context) }]);
        },
    },

    onBeforeRestRequest(req) {
        if (req.method !== "GET") return;
        const m = req.url.match(/^\/channels\/(\d+)\/messages(?:\?|$)/);
        if (m && !/[?&]limit=1(?:&|$)/.test(req.url)) currentChannelId = m[1];
    },

    messagePopoverButton: {
        icon: "icons/Clock.svg",
        render(message) {
            if (!doesHaveHistory(cache.get(message.id))) return null;
            return {
                label: t("Clear history"),
                icon: "icons/Clock.svg",
                onClick() {
                    const entry = cache.get(message.id);
                    if (!entry || !doesHaveHistory(entry)) return;
                    if (settings.store.permanentlyRemoveLogByDefault) confirmRemoval(entry.id);
                    else clearMessageHistory(entry);
                },
            };
        },
    },

    start() {
        refreshPresentation();
        cleanups.push(equicord.userSettings.onChange(refreshPresentation));
        cache.clear();
        nonces.clear();
        channels.clear();
        selfRolesByGuild.clear();
        disabledDiffMessages.clear();
        const me = UserStore.getCurrentUser();
        selfId = typeof me?.id === "string" ? me.id : null;
        // Materialize the new default so a fresh install is distinct from a legacy temporary logger.
        settings.plain.saveMessages = settings.store.saveMessages;
        activateArchive();
        registerRestoredRows();
        restoreSelection(getActiveChannelId());
        const viewLogs = "MessageLoggerViewLogs";
        const icon = "icons/PaperClock.svg";
        addMessagePopoverButton(viewLogs, message => {
            if (!nativeHistory.has(message.id)) {
                if (!doesHaveHistory(cache.get(message.id)) || !getLogs().some(log => log.id === message.id)) return null;
            }
            return {
                label: t("View in logs"),
                icon,
                onClick: () => openLogsModal("message:" + message.id),
            };
        }, icon);
        cleanups.push(() => removeMessagePopoverButton(viewLogs));
        const cleanup = setInterval(() => {
            if (settings.store.timeBasedCleanupMinutes > 0 && getLogs().length) saveLogs(getLogs());
        }, 60_000);
        cleanups.push(() => clearInterval(cleanup));
        for (const g of GuildStore.getGuilds()) recordGuildSelfRoles(g, selfId);
        removeStyle = registerStyle("ml-reply-overhang", REPLY_OVERHANG_CSS);
        refreshAllLoggedRows();

        function dmChannelId(userId?: string) {
            if (!userId) return;
            return ChannelStore.getChannels().find(ch => ch.type === 1 && (
                ch.recipient_ids?.includes(userId) || ch.recipients?.some((u: any) => u?.id === userId)
            ))?.id;
        }

        function onClearChannel({ channelId }: Equicord.UiClickEvent) {
            if (!channelId) return;
            for (const entry of cache.values()) {
                if (entry.channelId === channelId && doesHaveHistory(entry)) clearMessageHistory(entry);
            }
        }

        const renderClearChannel = ({ channelId }: Equicord.ContextMenuContext) =>
            [...cache.values()].some(entry => entry.channelId === channelId && doesHaveHistory(entry)) ? {} : null;

        cleanups.push(
            addContextMenuItem("channel-context", {
                id: "vc-ml-clear-channel",
                label: t("Clear Message Log"),
                danger: true,
                after: ["Mark as Read", "Mark As Read"],
                render: renderClearChannel,
                onClick: onClearChannel,
            }),
            addContextMenuItem("thread-context", {
                id: "vc-ml-clear-thread",
                label: t("Clear Message Log"),
                danger: true,
                after: ["Mark as Read", "Mark As Read"],
                render: renderClearChannel,
                onClick: onClearChannel,
            }),
            addContextMenuItem("user-context", {
                id: "vc-ml-clear-user",
                label: t("Clear Message Log"),
                danger: true,
                after: ["Mark as Read", "Mark As Read"],
                render(context) {
                    return renderClearChannel({ ...context, channelId: dmChannelId(context.userId) });
                },
                onClick(event) {
                    onClearChannel({ ...event, channelId: dmChannelId(event.userId) });
                },
            }),
            addContextMenuItem("gdm-context", {
                id: "vc-ml-clear-gdm",
                label: t("Clear Message Log"),
                danger: true,
                after: ["Mark as Read", "Mark As Read"],
                render: renderClearChannel,
                onClick: onClearChannel,
            }),
        );
    },

    stop() {
        flushLogs();
        removeStyle?.();
        removeStyle = null;
        while (cleanups.length) cleanups.pop()?.();
        for (const entry of cache.values()) {
            if (doesHaveHistory(entry) || entry.previewDeleted) {
                updateMessage(entry.channelId, entry.id, { __equicordClearMessageLogger: true });
            }
        }
        cache.clear();
        nonces.clear();
        channels.clear();
        selfRolesByGuild.clear();
        disabledDiffMessages.clear();
        mutedGuilds.clear();
        currentChannelId = null;
        resetPages();
        selfId = null;
    },

    gateway: {
        "equicord:channel-mounted"({ channelId }: { channelId: string }) {
            currentChannelId = channelId;
            restoreSelection(channelId);
        },
        "equicord:channel-hydrated"({ channelId }: { channelId: string }) {
            if (getActiveChannelId() !== channelId) return;
            loadedPages.add(channelId);
            schedulePage(channelId);
        },
        "equicord:messages-loaded"({ channelId }: { channelId: string }) {
            loadedPages.add(channelId);
            schedulePage(channelId);
        },
        "equicord:channel-select"({ channelId }: { channelId?: string }) {
            if (currentChannelId !== channelId) renderedRows.clear();
            currentChannelId = channelId ?? null;
            restoreSelection(channelId);
            if (localAnchor && channelId !== localAnchor.channelId) removeLocalAnchor();
        },
        MESSAGE_CREATE({ channel_id, id }: { channel_id: string; id: string }) {
            if (localAnchor?.channelId === channel_id && id !== localAnchor.id) schedulePage(channel_id);
        },
        "equicord:logger-file-error"() { showToast?.(t("Could not save or locate a Message Logger file."), "warning"); },
        "equicord:logger-preview"({ key, src }: { key: string; src?: string }) { receivePreview(key, src); },
        "equicord:logger-folder"() { showToast?.(t("Updated the Message Logger folder."), "success"); },
        "equicord:logger-usage"({ account, bytes }: { account: string; bytes: number }) {
            if (account === selfId) showToast?.(t("Saved entries: {0} · Attachments: {1} MB", getLogs().length, (bytes / 1048576).toFixed(2)), "info");
        },
        "equicord:context-menu-click"({ owner, id, messageId }: Equicord.UiClickEvent) {
            if (owner === "MessageLogger" && id === "ml-remove-history" && messageId && settings.store.permanentlyRemoveLogByDefault) {
                removePermanentLog(messageId);
            }
        },
        USER_GUILD_SETTINGS_UPDATE(entry: Record<string, any>) {
            recordGuildMuteState(entry);
        },
        READY(data: { user?: { id?: string }; guilds?: Record<string, any>[]; merged_members?: any[][]; user_guild_settings?: { entries?: Record<string, any>[] } | Record<string, any>[] }) {
            refreshPresentation();
            if (data.user?.id && data.user.id !== selfId) {
                if (selfId) files("forget-buffer");
                flushLogs();
                for (const entry of cache.values()) {
                    if (doesHaveHistory(entry) || entry.previewDeleted) updateMessage(entry.channelId, entry.id, { __equicordClearMessageLogger: true });
                }
                cache.clear();
                nonces.clear();
                channels.clear();
                selfRolesByGuild.clear();
                disabledDiffMessages.clear();
                currentChannelId = null;
                resetPages();
                selfId = data.user.id;
                activateArchive();
                restoreSelection(getActiveChannelId());
            }
            mutedGuilds.clear();
            const mutes = data.user_guild_settings;
            for (const entry of Array.isArray(mutes) ? mutes : mutes?.entries ?? []) recordGuildMuteState(entry);
            if (Array.isArray(data?.guilds)) {
                const mergedMembers = Array.isArray(data.merged_members) ? data.merged_members : [];
                for (let i = 0; i < data.guilds.length; i++) {
                    const g = data.guilds[i];
                    recordGuildSelfRoles(g, selfId, Array.isArray(mergedMembers[i]) ? mergedMembers[i] : undefined);
                    if (Array.isArray(g?.channels)) {
                        for (const ch of g.channels) recordChannel(ch, g.id);
                    }
                }
            }
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuildSelfRoles(g);
            if (Array.isArray(g?.channels)) {
                for (const ch of g.channels) recordChannel(ch, g.id);
            }
        },
        GUILD_DELETE(g: { id?: string }) {
            if (typeof g?.id === "string") selfRolesByGuild.delete(g.id);
        },
        GUILD_MEMBER_UPDATE(m: Record<string, any>) {
            const gId = typeof m?.guild_id === "string" ? m.guild_id : "";
            const uid = String(m?.user?.id ?? m?.user_id ?? "");
            const myId = getSelfId();
            if (gId && myId && uid === myId && Array.isArray(m?.roles)) {
                selfRolesByGuild.set(gId, new Set(m.roles.map(String)));
            }
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        "equicord:extension-click"(payload: { slot?: string; messageId?: string }) {
            if (payload?.slot !== "message_edit_history" || !payload.messageId) return;
            const entry = cache.get(payload.messageId);
            if (entry) openHistoryModal(entry);
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            if (nativeHistory.has(data?.id)) return;
            if (!data || typeof data.id !== "string" || typeof data.channel_id !== "string") return;

            let mutated = false;
            const myId = getSelfId();
            if (data.nonce && data.author?.id && data.author.id !== myId) {
                const nonceKey = `${data.channel_id}:${String(data.nonce)}`;
                const prevId = nonces.get(nonceKey);
                if (prevId && prevId !== data.id) {
                    delete data.nonce;
                    mutated = true;
                } else {
                    if (nonces.size >= MAX_CACHE) {
                        const first = nonces.keys().next().value;
                        if (first !== undefined) nonces.delete(first);
                    }
                    nonces.set(nonceKey, data.id);
                }
            }

            if ((Number(data.flags) & EPHEMERAL) !== 0) {
                if (mutated) return data;
                return;
            }
            if (data.guild_id && !settings.store.cacheMessagesFromServers
                && data.channel_id !== getActiveChannelId() && !doesMentionMe(data)) {
                const allowed = parseIdSet(settings.store.whitelistedIds);
                if (![data.author?.id, data.channel_id, data.guild_id].some(id => allowed.has(id))) {
                    if (mutated) return data;
                    return;
                }
            }
            const ts = parseTimestampMs(data.timestamp);
            putCached({
                id: data.id,
                channelId: data.channel_id,
                replyTo: replyTarget(data),
                avatar: data.author?.avatar,
                displayName: data.member?.nick ?? data.author?.global_name,
                guildId: typeof data.guild_id === "string" ? data.guild_id : undefined,
                authorId: typeof data.author?.id === "string" ? data.author.id : undefined,
                author: String(data?.author?.username ?? data?.author?.id ?? "Unknown"),
                webhookId: data?.webhook_id,
                mentionsMe: doesMentionMe(data ?? {}),
                embedFlags: embedFlags(data?.embeds),
                authorBot: Boolean(data.author?.bot),
                flags: Number(data.flags) || 0,
                content: typeof data.content === "string" ? data.content : "",
                timestamp: ts,
                firstEditTimestamp: ts,
                deleted: false,
                highlightHidden: false,
                history: [],
                attachments: Array.isArray(data.attachments) ? data.attachments.slice() : [],
                deletedAttachmentIds: new Set(),
            });

            const cached = cache.get(data.id);
            if (cached?.previewDeleted) syncRowVisuals(cached);
            if (settings.store.bufferRecentMedia && settings.store.saveMessages && settings.store.logDeletedAttachments
                && cached?.attachments.length && cached.channelId === getActiveChannelId() && !shouldIgnore(cached, false)) {
                for (const file of filterAllowedAttachments(cached.attachments)) {
                    if (file.url) files("buffer", file.url);
                }
            }
            if (mutated) return data;
        },

        MESSAGE_UPDATE(data: Record<string, any>) {
            if (!data || typeof data.id !== "string") return;
            let prev = cache.get(data.id);
            if (!prev && typeof data.channel_id === "string") {
                const fromStore = MessageStore.getMessage(data.channel_id, data.id);
                if (fromStore) {
                    prev = getOrHydrateCached(data.channel_id, data.id, data.guild_id);
                }
            }
            if (!prev || prev.deleted) return;

            const ignore = shouldIgnore(prev, true);
            let mutated = false;
            let visualChanged = false;

            if (ignore && typeof data.content === "string") prev.content = data.content;
            if (!ignore && typeof data.content === "string" && data.content !== prev.content) {
                const ts = parseTimestampMs(data.edited_timestamp);
                if (prev.history.length === 0) {
                    prev.firstEditTimestamp = prev.timestamp;
                }
                recordLog(prev, "edited", data.content);
                prev.history.push({ content: prev.content, timestamp: ts });
                prev.content = data.content;
                visualChanged = true;
            }

            if (Array.isArray(data.embeds)) prev.embedFlags = embedFlags(data.embeds);
            if (typeof data.content === "string" || Array.isArray(data.mentions) || typeof data.mention_everyone === "boolean") {
                prev.mentionsMe = doesMentionMe({ ...data, content: prev.content, author: { id: prev.authorId } });
            }
            if (Array.isArray(data.attachments)) {
                const deleted = new Set<string>();
                if (!ignore && settings.store.logDeletedAttachments && prev.attachments.length) {
                    const current = new Map(data.attachments.map((a: any) => [a.id, a] as const));
                    const merged = prev.attachments.map(old => {
                        if (!current.has(old.id)) deleted.add(String(old.id));
                        const file = current.get(old.id) ?? old;
                        current.delete(old.id);
                        return file;
                    });
                    if (deleted.size) {
                        const removed = prev.attachments.filter(a => deleted.has(String(a.id)) && !prev.deletedAttachmentIds.has(String(a.id)));
                        if (removed.length) {
                            if (!visualChanged) recordLog(prev, "edited", prev.content);
                            if (settings.store.saveMessages && selfId) {
                                for (const file of filterAllowedAttachments(removed)) {
                                    if (file.url) files("save", file.url);
                                }
                            }
                        }
                        data.attachments = merged.concat([...current.values()]);
                        mutated = true;
                    }
                }
                visualChanged ||= deleted.size > 0 || prev.deletedAttachmentIds.size > 0;
                prev.deletedAttachmentIds = deleted;
                prev.attachments = data.attachments.slice();
            }

            if (visualChanged) {
                syncRowVisuals(prev);
            }
            if (mutated) return data;
        },

        MESSAGE_DELETE(data: { id?: string; channel_id?: string; guild_id?: string; __equicordLoggerCleanup?: boolean }) {
            if (!data || typeof data.id !== "string" || typeof data.channel_id !== "string") return;
            // The local event is delivered after its anchor or native row was forgotten.
            if (data.__equicordLoggerCleanup || localAnchor?.id === data.id) return;
            if (handleMessageDelete(data.channel_id, data.id, data.guild_id)) {
                return false;
            }
        },

        "equicord:local-message-delete"(data: { id?: string; channelId?: string }) {
            if (!data || typeof data.id !== "string" || typeof data.channelId !== "string") return;
            const prev = getOrHydrateCached(data.channelId, data.id);
            if (!prev.authorId) {
                const myId = getSelfId();
                if (myId && !canManageMessagesInChannel(data.channelId, myId)) {
                    prev.authorId = myId;
                }
            }
            if (handleMessageDelete(data.channelId, data.id, prev.guildId)) {
                return false;
            }
        },

        MESSAGE_DELETE_BULK(data: { ids?: string[]; channel_id?: string; guild_id?: string }) {
            if (!data || !Array.isArray(data.ids) || typeof data.channel_id !== "string") return;
            const remaining: string[] = [];
            let kept = 0;
            for (const id of data.ids) {
                if (handleMessageDelete(data.channel_id, id, data.guild_id)) {
                    kept++;
                } else {
                    remaining.push(id);
                }
            }
            if (kept === 0) return;
            if (remaining.length === 0) return false;
            data.ids = remaining;
            return data;
        },
    },
});
