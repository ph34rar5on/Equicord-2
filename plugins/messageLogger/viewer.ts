import { t } from "./i18n";
import { messageBody } from "./format";
import { ChannelStore, GuildStore } from "@api/Stores";
import { reactorAvatar } from "@utils/reactionUsers";
import { copyToClipboard } from "@utils/clipboard";
import { confirmAction, openModal } from "@utils/modal";
import { openChannel, openUserProfile, showToast } from "@utils/native";
import { filterLogsByQuery, type LoggedEntry, logKey } from "./search";

export type LogFilter = string | { channelId?: string; userId?: string; guildId?: string };

interface Archive {
    options: { ShowWhereMessageIsFrom: boolean; sortNewest: boolean; messagesToDisplayAtOnceInLogs: number };
    accountId(): string | null;
    getLogs(): LoggedEntry[];
    saveLogs(entries: LoggedEntry[]): void;
    archivedVersions(id: string): LoggedEntry[];
    files(operation: "preview" | "reveal", url?: string): void;
    handleImportLogs(): Promise<void>;
    openHistoryModal(data: {
        content: string;
        firstEditTimestamp: number;
        history: { content: string; timestamp: number }[];
    }): void;
}

export function formatTimestamp(ms: number): string {
    const d = new Date(ms);
    if (!Number.isFinite(d.getTime())) return "";
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    const now = new Date();
    const sameDay = d.getFullYear() === now.getFullYear()
        && d.getMonth() === now.getMonth()
        && d.getDate() === now.getDate();
    if (sameDay) return `${hh}:${mm}`;
    const mo = String(d.getMonth() + 1).padStart(2, "0");
    const dy = String(d.getDate()).padStart(2, "0");
    return `${mo}/${dy}/${d.getFullYear()} ${hh}:${mm}`;
}

function formatWhereFrom(entry: LoggedEntry): string {
    const ch = entry.channelId ? ChannelStore.getChannel(entry.channelId) : undefined;
    const guildId = entry.guildId ?? (typeof ch?.guild_id === "string" ? ch.guild_id : undefined);
    const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
    if (ch?.type === 1) return t("From {0}'s DMs", entry.author);
    if (ch?.type === 3 && ch?.name) return t("From {0} Group DM", ch.name);
    const channel = ch?.name || entry.channelName;
    const server = guild?.name || entry.guildName;
    if (channel && server) return t("From {0} in {1}", "#" + channel, server);
    if (channel) return t("From #{0}", channel);
    if (server) return t("From {0}", server);
    return "";
}

function isGroupStart(curr: LoggedEntry, prev: LoggedEntry | undefined): boolean {
    if (!prev) return true;
    if (curr.id === prev.id || curr.channelId !== prev.channelId) return true;
    if ((curr.authorId || curr.author) !== (prev.authorId || prev.author)) return true;
    return Math.abs(curr.at - prev.at) >= 5 * 60_000;
}

let previewListener: ((key: string, src?: string) => void) | undefined;

export function receivePreview(key: string, src?: string) {
    previewListener?.(key, src);
}

export function openViewer(archive: Archive, filter?: LogFilter) {
    const { options, accountId, getLogs, saveLogs, archivedVersions, files, handleImportLogs, openHistoryModal } = archive;
    type LogTab = "Deleted" | "Edited" | "Ghost Pinged";

    function details(log: LoggedEntry, refresh: () => void, update: () => void, close: () => void) {
        const owner = accountId();
        const copies = {
            Content: log.after ?? log.content, "Message ID": log.id, "User ID": log.authorId,
            "Channel ID": log.channelId, "Server ID": log.guildId,
        };
        const content = log.after ?? log.content;
        const history = archivedVersions(log.id);
        const button = (label: string, action: string, icon?: string): Equicord.UiNode => ({
            type: "button", id: "ml-" + action, label: icon ? "" : label, action, size: "small",
            icon, tooltip: icon ? label : undefined, variant: action === "delete" ? "danger" : "secondary",
        });
        const author = log.authorId && !log.imported
            ? reactorAvatar({ id: log.authorId, username: log.author, global_name: log.displayName ?? undefined, avatar: log.avatar ?? undefined }, 40)
            : { type: "avatar" as const, name: log.author, size: 40 };
        const where = formatWhereFrom(log);
        const times: Equicord.UiNode[] = [];
        for (const [label, at] of [["Sent", log.timestamp], [log.kind === "edited" ? "Edited" : "Deleted", log.at]] as const) {
            if (typeof at !== "number") continue;
            const time = formatTimestamp(at) + ":" + String(new Date(at).getSeconds()).padStart(2, "0");
            times.push({ type: "text", text: t(label) + " · " + time, color: "theme:text-muted", size: 12 });
        }
        const children: Equicord.UiNode[] = [
            { type: "row", gap: 12, flexShrink: 0, children: [
                author,
                { type: "stack", flexGrow: 1, gap: 3, children: [
                    { type: "text", text: author.name, size: 16, weight: 600, color: "theme:text-default" },
                    ...(where ? [{ type: "text" as const, text: where, size: 13, color: "theme:text-muted" }] : []),
                ] },
                ...(log.authorId ? [button(t("Open profile"), "profile", "icons/User.svg")] : []),
            ] },
            { type: "row", gap: 16, wrap: true, flexShrink: 0, children: times },
            { type: "divider" },
        ];
        const messageIndex = children.length;
        let revealed = false;
        if (content) children.push(messageBody(content, "theme:text-default", 16));
        if (content.includes("||")) children.push({ type: "row", children: [button(t("Reveal spoilers"), "spoilers")] });

        const previews = new Map<string, Equicord.UiNode[]>();
        previewListener = (key, src) => {
            const slot = previews.get(key);
            if (!slot || owner !== accountId()) return;
            previews.delete(key);
            slot[0] = src
                ? { type: "stack", width: 144, height: 112, flexShrink: 0, children: [
                    { type: "image", src, width: 144, height: 112, radius: 6 },
                ] }
                : { type: "text", text: t("No local preview available"), size: 12, color: "theme:text-muted" };
            update();
        };
        for (const [i, file] of (log.attachments ?? []).entries()) {
            const match = file.url?.match(/^https:\/\/(?:cdn\.discordapp\.com|media\.discordapp\.net)\/attachments\/(\d+)\/(\d+)\/[^/?]+\.([a-z0-9]+)(?:\?|$)/i);
            const row: Equicord.UiNode[] = [];
            const preview = match && /^(png|webp|gif|jpe?g)$/i.test(match[3]);
            if (preview) {
                previews.set(match[1] + "-" + match[2] + "." + match[3].toLowerCase(), row);
                row.push({ type: "text", text: t("Checking local preview..."), color: "theme:text-muted" });
            }
            row.push({ type: "stack", flexGrow: 1, children: [
                { type: "text", text: file.filename, weight: 600, color: "theme:text-default" },
            ] });
            if (match && /^(png|webp|gif|jpe?g|avif|mp4|webm|mp3|ogg|wav|mov|flac|m4a)$/i.test(match[3])) {
                row.push(button(t("Show cached file · {0}", file.filename), "attachment:" + i, "icons/Folder.svg"));
            }
            children.push({ type: "row", gap: 12, flexShrink: 0, children: row });
            if (preview) files("preview", file.url);
        }
        const actions = [button(t("Jump to message"), "jump")];
        if (history.length) actions.push(button(t("View edit history"), "history"));
        if (copies.Content) actions.push(button(t("Copy {0}", t("Content")), "copy:Content", "icons/Copy.svg"));
        actions.push(button(t("Details"), "more", "icons/MoreHorizontal.svg"));
        const more = Object.entries(copies).filter(([label, value]) => label !== "Content" && value)
            .map(([label]) => button(t("Copy " + label), "copy:" + label));
        more.push(button(t("Delete saved entry"), "delete"));
        const tools: Equicord.UiNode[] = [{ type: "row", gap: 8, wrap: true, children: actions }];
        return {
            body: { type: "stack", gap: 14, children: [
                { type: "scroll", id: "ml-details", maxHeight: 380, reservedHeight: 290, gap: 12, children },
                { type: "stack", gap: 8, children: tools },
            ] } as Equicord.UiNode,
            onAction(action: string) {
                if (owner !== accountId()) return;
                if (action === "more") {
                    if (tools.length > 1) tools.pop();
                    else tools.push({ type: "row", gap: 6, wrap: true, children: more });
                    update();
                }
                if (action === "spoilers") {
                    revealed = !revealed;
                    children[messageIndex] = messageBody(revealed ? content.replace(/\|\|([\s\S]*?)\|\|/g, "$1") : content);
                    children[messageIndex + 1] = { type: "row", children: [button(revealed ? t("Hide spoilers") : t("Reveal spoilers"), "spoilers")] };
                    update();
                }
                if (action === "jump") {
                    if (openChannel?.(log.channelId, log.guildId ?? null, log.id)) close();
                    else showToast?.(t("Could not open this channel."), "warning");
                }
                if (action === "profile" && log.authorId) openUserProfile?.(log.authorId);
                if (action === "history") openHistoryModal({
                    content: history.at(-1)?.after ?? log.content,
                    firstEditTimestamp: log.timestamp ?? history[0].at,
                    history: history.map(e => ({ content: e.before!, timestamp: e.at })),
                });
                if (action.startsWith("attachment:")) {
                    const file = log.attachments?.[Number(action.slice(11))];
                    if (file?.url) files("reveal", file.url);
                }
                if (action.startsWith("copy:")) copyToClipboard?.(copies[action.slice(5) as keyof typeof copies] ?? "");
                if (action === "delete") confirmAction({
                    title: t("Delete saved entry?"), body: t("This permanently removes this entry from the local archive."), confirmText: t("Delete"),
                    onConfirm() {
                        if (owner !== accountId()) return;
                        saveLogs(getLogs().filter(e => logKey(e) !== logKey(log)));
                        refresh();
                    },
                });
            },
        };
    }

    function openLogsModal(filterOrQuery?: LogFilter): void {
        let initialQuery = "";
        if (typeof filterOrQuery === "string") {
            initialQuery = filterOrQuery;
        } else if (filterOrQuery) {
            const parts: string[] = [];
            if (filterOrQuery.guildId) parts.push(`server:${filterOrQuery.guildId}`);
            if (filterOrQuery.channelId) parts.push(`channel:${filterOrQuery.channelId}`);
            if (filterOrQuery.userId) parts.push(`user:${filterOrQuery.userId}`);
            initialQuery = parts.join(" ");
        }

        const account = accountId();
        let currentTab: LogTab = "Deleted";
        if (initialQuery.startsWith("message:")) {
            const record = getLogs().find(e => e.kind === "deleted" && e.id === initialQuery.slice(8));
            if (record?.ghostPing) currentTab = "Ghost Pinged";
        }
        let query = initialQuery;
        let sortNewest = Boolean(options.sortNewest);
        let numDisplayed = Math.max(Number(options.messagesToDisplayAtOnceInLogs) || 100, 1);

        let displayed: LoggedEntry[] = [];
        const getVisibleForState = () => {
            const all = getLogs();
            const queried = filterLogsByQuery(all, query);
            const tabFiltered = queried.filter(e => {
                if (currentTab === "Ghost Pinged") return Boolean(e.ghostPing);
                if (currentTab === "Edited") return e.kind === "edited";
                return e.kind === "deleted" && !e.ghostPing;
            });
            const ordered = tabFiltered.sort((a, b) => sortNewest ? b.at - a.at : a.at - b.at);
            return {
                allCount: all.length,
                totalMatching: queried.length,
                statusTotal: ordered.length,
                visible: ordered.slice(0, numDisplayed),
            };
        };

        const buildView = () => {
            const { allCount, totalMatching, statusTotal, visible } = getVisibleForState();
            displayed = visible;
            const listChildren: Equicord.UiNode[] = [];

            if (allCount === 0 || (totalMatching === 0 && !query.trim())) {
                listChildren.push({
                    type: "stack",
                    gap: 10,
                    align: "center",
                    paddingY: 40,
                    children: [
                        { type: "text", text: t("No saved messages yet"), size: 16, weight: 600, color: "theme:text-default" },
                        { type: "button", id: "mle-empty-import", label: t("Import Logs"), variant: "primary", action: "import-logs" },
                    ],
                });
            } else if (visible.length === 0) {
                const suggestions: Record<LogTab, [string, string]> = {
                    "Deleted": ["Edited", "Ghost Pinged"],
                    "Edited": ["Ghost Pinged", "Deleted"],
                    "Ghost Pinged": ["Deleted", "Edited"],
                };
                const [nextTab, lastTab] = suggestions[currentTab];
                listChildren.push({
                    type: "stack",
                    gap: 6,
                    align: "center",
                    paddingY: 40,
                    children: [
                        { type: "text", text: t("No results in {0}.", t(currentTab)), size: 15, weight: 600, color: "theme:text-default" },
                        { type: "text", text: t("Maybe try {0} or {1}", t(nextTab), t(lastTab)), size: 14, color: "theme:text-muted" },
                    ],
                });
            } else {
                for (let i = 0; i < visible.length; i++) {
                    const entry = visible[i];
                    const groupStart = isGroupStart(entry, visible[i - 1]);
                    const where = options.ShowWhereMessageIsFrom ? formatWhereFrom(entry) : "";
                    const isDeleted = entry.kind === "deleted" || Boolean(entry.ghostPing);
                    const contentNodes: Equicord.UiNode[] = [];

                    if (entry.kind === "edited" && entry.content.includes(" -> ")) {
                        const idx = entry.content.indexOf(" -> ");
                        const before = entry.before ?? entry.content.slice(0, idx);
                        const after = entry.after ?? entry.content.slice(idx + 4);
                        if (before) contentNodes.push(messageBody(before, "theme:text-muted", 13));
                        contentNodes.push(messageBody(after || t("(empty)")));
                    } else {
                        contentNodes.push(messageBody(entry.content || (entry.attachments?.length ? t("Attachment") : t("(empty)")),
                            isDeleted ? "theme:text-danger" : "theme:text-default"));
                    }

                    const action = "entry:" + i;
                    if (entry.attachments?.length) contentNodes.push({
                        type: "text", text: entry.attachments?.map(file => file.filename).join(" · ") ?? "", color: "theme:text-muted", size: 12,
                    });
                    if (where) {
                        contentNodes.push({
                            type: "text",
                            text: where,
                            size: 13,
                            color: "theme:text-default",
                        });
                    }

                    const detailButton: Equicord.UiNode = {
                        type: "button", id: "ml-entry-" + i, action, label: t("Details"), variant: "secondary", size: "small",
                    };
                    if (groupStart) {
                        listChildren.push({
                            type: "row",
                            align: "start",
                            gap: 12,
                            paddingX: 8,
                            paddingY: 6,
                            radius: 6,
                            hover: true,
                            pressAction: action,
                            contextAction: action,
                            children: [
                                { type: "avatar", userId: entry.authorId, name: entry.author, size: 40 },
                                {
                                    type: "stack",
                                    gap: 3,
                                    flexGrow: 1,
                                    children: [
                                        {
                                            type: "row",
                                            gap: 8,
                                            align: "center",
                                            children: [
                                                { type: "text", text: entry.author, size: 15, weight: 600, color: "theme:text-default" },
                                                { type: "text", text: formatTimestamp(entry.at), size: 12, color: "theme:text-muted" },
                                            ],
                                        },
                                        ...contentNodes,
                                    ],
                                },
                                detailButton,
                            ],
                        });
                    } else {
                        listChildren.push({
                            type: "row",
                            align: "start",
                            gap: 12,
                            paddingX: 8,
                            paddingY: 2,
                            radius: 6,
                            hover: true,
                            pressAction: action,
                            contextAction: action,
                            children: [
                                { type: "stack", width: 40, flexShrink: 0, children: [] },
                                {
                                    type: "stack",
                                    gap: 3,
                                    flexGrow: 1,
                                    children: contentNodes,
                                },
                                detailButton,
                            ],
                        });
                    }
                }

                if (visible.length < statusTotal) {
                    listChildren.push({
                        type: "row",
                        justify: "center",
                        paddingY: 8,
                        children: [
                            { type: "button", id: "mle-load-more", label: t("Load More"), variant: "secondary", size: "small", action: "load-more" },
                        ],
                    });
                }
            }

            const body: Equicord.UiNode = {
                type: "stack",
                gap: 12,
                children: [
                    {
                        type: "tabs",
                        active: currentTab,
                        action: "tab",
                        items: [
                            { id: "Deleted", label: t("Deleted") },
                            { id: "Edited", label: t("Edited") },
                            { id: "Ghost Pinged", label: t("Ghost Pinged") },
                        ],
                    },
                    {
                        type: "input",
                        id: "mle-filter-input",
                        value: query,
                        placeholder: t("Search messages, from:username, in:channel, has:image"),
                        action: "filter",
                    },
                    { type: "row", gap: 6, wrap: true, children: [
                        { type: "text", text: t("Results: {0}", statusTotal), color: "theme:text-muted" },
                        ...(["image", "video", "attachment", "link", "embed"] as const).map((kind): Equicord.UiNode => ({
                            type: "button", id: "has-" + kind, label: t(kind), size: "small", variant: "secondary",
                            action: "filter:" + query.replace(/\bhas:\S+/g, "").trim() + " has:" + kind,
                        })),
                        { type: "button", id: "ml-reset", label: t("Reset"), size: "small", variant: "secondary", action: "filter:" },
                    ] },
                    { type: "text", text: t("Filter by from:, in:, server:, message:, before:, after: or has:. Select a message for details and actions."), color: "theme:text-muted", size: 12 },
                    {
                        type: "scroll",
                        id: "mle-messages-scroll",
                        height: 340, reservedHeight: 360,
                        gap: 4,
                        paddingY: 4,
                        children: listChildren,
                    },
                ],
            };

            const footer: Equicord.CustomModalFooterButton[] = [
                {
                    id: "mle-sort",
                    label: sortNewest ? t("Sort Oldest First") : t("Sort Newest First"),
                    variant: "secondary",
                    action: "toggle-sort",
                },
                {
                    id: "mle-clear-visible",
                    label: t("Clear Visible Logs"),
                    variant: "danger_secondary",
                    disabled: visible.length === 0,
                    action: "clear-visible",
                },
                {
                    id: "mle-clear-all",
                    label: t("Clear All Logs"),
                    variant: "danger",
                    disabled: allCount === 0,
                    action: "clear-all",
                },
            ];

            return { body, footer };
        };

        let selected: ReturnType<typeof details> | undefined;
        function back() {
            previewListener = undefined;
            selected = undefined;
            modal.update(buildView());
        }
        const initial = buildView();
        const modal = openModal({
            title: t("Message Logs"),
            size: "lg",
            body: initial.body,
            footer: initial.footer,
            onClose() { previewListener = undefined; },
            onAction(action, value) {
                if (account !== accountId()) return;
                if (action === "back") return back();
                if (selected) return selected.onAction(action);
                if (action.startsWith("entry:")) {
                    const log = displayed[Number(action.slice(6))];
                    if (!log) return;
                    selected = details(log, back, () => {
                        if (selected) modal.update({ body: selected.body });
                    }, () => modal.close());
                    modal.update({ body: selected.body, footer: [
                        { id: "ml-back", label: t("Back to results"), action: "back", variant: "secondary" },
                    ] });
                    return;
                }
                if (action.startsWith("filter:")) {
                    query = action.slice(7);
                    numDisplayed = Math.max(1, options.messagesToDisplayAtOnceInLogs);
                    modal.update(buildView());
                    return;
                }
                if (action.startsWith("tab:")) {
                    const next = action.slice(4) as LogTab;
                    if (next === "Deleted" || next === "Edited" || next === "Ghost Pinged") {
                        currentTab = next;
                        numDisplayed = Math.max(Number(options.messagesToDisplayAtOnceInLogs) || 100, 1);
                        modal.update(buildView());
                    }
                    return;
                }
                if (action === "filter") {
                    query = String(value ?? "");
                    numDisplayed = Math.max(1, options.messagesToDisplayAtOnceInLogs);
                    modal.update(buildView());
                    return;
                }
                if (action === "toggle-sort") {
                    sortNewest = !sortNewest;
                    options.sortNewest = sortNewest;
                    modal.update(buildView());
                    return;
                }
                if (action === "load-more") {
                    numDisplayed += Math.max(Number(options.messagesToDisplayAtOnceInLogs) || 100, 1);
                    modal.update(buildView());
                    return;
                }
                if (action === "import-logs") {
                    void handleImportLogs().then(() => modal.update(buildView()));
                    return;
                }
                if (action === "clear-visible" || action === "clear-all") {
                    const all = action === "clear-all";
                    const entries = all ? getLogs() : displayed;
                    if (!entries.length) return;
                    const keys = new Set(entries.map(logKey));
                    confirmAction({
                        title: all ? t("Clear all logs?") : t("Clear visible logs?"),
                        body: t("Permanently delete {0} saved entries from this device?", entries.length),
                        confirmText: t("Delete"),
                        onConfirm() {
                            if (account !== accountId()) return;
                            saveLogs(getLogs().filter(e => !keys.has(logKey(e))));
                            modal.update(buildView());
                        },
                    });
                }
            },
        });
    }
    openLogsModal(filter);
}
