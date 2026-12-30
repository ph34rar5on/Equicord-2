import { addChannelToolbarButton } from "@api/HeaderBar";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openChannel, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    includePings: {
        type: OptionType.BOOLEAN,
        description: "Will also search for messages that @ the author directly",
        default: false,
        restartNeeded: false,
    },
    includeAuthor: {
        type: OptionType.BOOLEAN,
        description: "Will also search for messages that reply to the author in general, not just that exact message",
        default: false,
        restartNeeded: false,
    },
    hideButtonIfNoReply: {
        type: OptionType.BOOLEAN,
        description: "Hides the button if there are no replies to the message",
        default: true,
        restartNeeded: true,
    },
});

interface ReplySession {
    channelId: string;
    guildId: string | null;
    replies: Record<string, any>[];
    index: number;
}

let session: ReplySession | null = null;
const barCleanups: (() => void)[] = [];

function clearNavigator(): void {
    session = null;
    while (barCleanups.length) barCleanups.pop()?.();
}

function jumpToCurrent(): void {
    if (!session) return;
    const reply = session.replies[session.index];
    if (!reply?.id) return;
    openChannel?.(reply.channel_id || session.channelId, session.guildId, reply.id);
}

function mountNavigator(next: ReplySession): void {
    clearNavigator();
    session = next;
    barCleanups.push(
        addChannelToolbarButton("find-reply-prev", () => {
            if (!session || session.replies.length <= 1) return null;
            return {
                icon: "icons/ChevronSmallLeft.svg",
                label: "Previous reply",
                tooltip: "Jump to previous reply",
                disabled: session.index <= 0,
                onClick() {
                    if (!session || session.index <= 0) return;
                    session.index--;
                    jumpToCurrent();
                },
            };
        }, 200),
        addChannelToolbarButton("find-reply-count", () => {
            if (!session || session.replies.length <= 1) return null;
            return {
                icon: "icons/ChatArrowRight.svg",
                label: `${session.index + 1}/${session.replies.length}`,
                showLabel: true,
                tooltip: "Jump to current reply",
                onClick: jumpToCurrent,
            };
        }, 201),
        addChannelToolbarButton("find-reply-next", () => {
            if (!session || session.replies.length <= 1) return null;
            return {
                icon: "icons/ChevronSmallRight.svg",
                label: "Next reply",
                tooltip: "Jump to next reply",
                disabled: session.index >= session.replies.length - 1,
                onClick() {
                    if (!session || session.index >= session.replies.length - 1) return;
                    session.index++;
                    jumpToCurrent();
                },
            };
        }, 202),
        addChannelToolbarButton("find-reply-close", () => {
            if (!session || session.replies.length <= 1) return null;
            return {
                icon: "icons/XSmall.svg",
                label: "Close reply navigator",
                tooltip: "Close reply navigator",
                onClick: clearNavigator,
            };
        }, 203),
    );
}

function compareSnowflakes(a: string, b: string): number {
    if (a.length !== b.length) return a.length - b.length;
    return a < b ? -1 : a > b ? 1 : 0;
}

function findReplies(channelId: string, targetId: string, target: Record<string, any>) {
    const messages = MessageStore.getMessages(channelId, 256)
        .filter(m => m && !m.deleted && typeof m.id === "string");
    const byId = new Map(messages.map(m => [m.id, m]));
    const author = target.author?.id ?? byId.get(targetId)?.author?.id;
    const timestamp = target.timestamp ?? byId.get(targetId)?.timestamp;
    return messages.filter(other => {
        if (other.id === targetId) return false;
        if (timestamp && other.timestamp) {
            if (String(other.timestamp).localeCompare(String(timestamp)) <= 0) return false;
        } else if (compareSnowflakes(other.id, targetId) <= 0) return false;
        const replyTo = other.message_reference?.message_id ?? other.messageReference?.message_id;
        if (replyTo === targetId) return true;
        if (!author) return false;
        if (settings.store.includePings && other.content?.includes(`<@${author}>`)) return true;
        return settings.store.includeAuthor && byId.get(replyTo)?.author?.id === author;
    }).sort((a, b) => a.timestamp && b.timestamp
        ? String(a.timestamp).localeCompare(String(b.timestamp))
        : compareSnowflakes(a.id, b.id));
}

definePlugin({
    name: "FindReply",
    description: "Jumps to the earliest reply to a message in a channel (lets you follow past conversations more easily).",
    tags: ["Chat", "Shortcuts"],
    authors: [Devs.newwares],
    settings,

    stop() {
        clearNavigator();
    },

    gateway: {
        "equicord:channel-select"(data: { channelId?: string; }) {
            if (data?.channelId && data.channelId !== session?.channelId) {
                clearNavigator();
            }
        },
    },

    messagePopoverButton: {
        icon: "icons/ChatArrowRight.svg",
        render(message) {
            if (!message.id) return null;
            const replies = findReplies(message.channel_id, message.id, message);
            if (settings.store.hideButtonIfNoReply && !replies.length) return null;
            return {
                label: "Jump to Reply",
                icon: "icons/ChatArrowRight.svg",
                onClick(event) {
                    if (!event.channelId || !event.messageId) return;
                    clearNavigator();
                    if (!replies.length) {
                        showToast?.("Couldn't find a reply.", "critical");
                        return;
                    }
                    const rawGuild = event.guildId || ChannelStore.getChannel(event.channelId)?.guild_id || null;
                    const guildId = rawGuild === "@me" ? null : rawGuild;
                    if (replies.length > 1) {
                        mountNavigator({ channelId: event.channelId, guildId, replies, index: 0 });
                    }
                    openChannel?.(replies[0].channel_id || event.channelId, guildId, replies[0].id);
                },
            };
        },
    },
});
