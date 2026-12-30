import { migratePluginSettings } from "@api/Settings";
import { ChannelStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openChannel, openUserProfile, showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

migratePluginSettings("FullSearchContext", "SearchReply");

definePlugin({
    name: "FullSearchContext",
    description: "Makes the message context menu in message search results have all options you'd expect",
    tags: ["Utility"],
    authors: [Devs.Ven, Devs.Aria],
    isVencord: true,
    contextMenus: {
        "message-actions": (children, { channelId, messageId, guildId, userId, isSearchResult }) => {
            if (!isSearchResult || !channelId || !messageId) return;
            const items = children.flat();
            const existing = new Set(items.map(item => item?.label?.trim().toLowerCase()));
            const ids = new Set(items.map(item => item?.id));
            if (ids.has(`devmode-copy-id-${messageId}`)) existing.add("copy message id");
            if (userId && ids.has(`devmode-copy-id-${userId}`)) existing.add("copy author id");
            const guild = guildId || ChannelStore.getChannel(channelId)?.guild_id || null;
            const target = { channelId, messageId };
            const rows: Equicord.ContextMenuRow[] = [
                {
                    id: "vc-full-search-jump",
                    label: "Jump to Message",
                    onClick: () => openChannel?.(channelId, guild, messageId),
                },
                {
                    id: "vc-full-search-copy-link",
                    label: "Copy Message Link",
                    onClick: () => copyToClipboard?.(`https://discord.com/channels/${guild ?? "@me"}/${channelId}/${messageId}`),
                },
                {
                    id: "vc-full-search-copy-id",
                    label: "Copy Message ID",
                    onClick: () => copyToClipboard?.(messageId),
                },
                {
                    id: "vc-full-search-copy-text",
                    label: "Copy Text",
                    async onClick() {
                        const content = (await getContextMessage(target))?.content;
                        if (content) copyToClipboard?.(content);
                        else showToast?.("No message text available.", "warning");
                    },
                },
                {
                    id: "vc-full-search-copy-author-id",
                    label: "Copy Author ID",
                    async onClick() {
                        const author = userId || (await getContextMessage(target))?.author?.id;
                        if (author) copyToClipboard?.(String(author));
                    },
                },
                {
                    id: "vc-full-search-profile",
                    label: "View Profile",
                    async onClick() {
                        const author = userId || (await getContextMessage(target))?.author?.id;
                        if (author) openUserProfile?.(String(author));
                    },
                },
            ];
            const missing = rows.filter(row => !existing.has(row.label?.toLowerCase()));
            if (missing.length) children.push(missing);
        },
    },
});
