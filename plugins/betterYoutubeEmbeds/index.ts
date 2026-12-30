import { addMessageAccessory, removeMessageAccessory } from "@api/MessageAccessories";
import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const expandedDescriptions = new Map<string, string>();

function forgetMessage(channelId: string, messageId: string) {
    const prefix = channelId + ":" + messageId + ":";
    for (const key of expandedDescriptions.keys()) {
        if (key.startsWith(prefix)) expandedDescriptions.delete(key);
    }
}

const settings = definePluginSettings({
    fixBlockedEmbeds: {
        type: OptionType.BOOLEAN,
        description: "Restore videos blocked from displaying in Discord, for example by UMG",
        default: true,
        restartNeeded: true,
    },
    blockAds: {
        type: OptionType.BOOLEAN,
        description: "Blocks ads in YouTube embeds and WatchTogether. Video may take some seconds to load, due to YouTube's anti-ad measures",
        default: true,
        restartNeeded: true,
    },
    youtubeDescription: {
        type: OptionType.BOOLEAN,
        description: "Adds descriptions to youtube video embeds",
        default: false,
        restartNeeded: true,
    },
});

definePlugin({
    name: "BetterYouTubeEmbeds",
    description: "Block ads & bypass UMG blocks",
    tags: ["Media", "Utility"],
    searchTerms: ["YoutubeAdblock", "FixYoutubeEmbeds", "YoutubeDescription"],
    authors: [Devs.coolelectronics, Devs.ImLvna, Devs.Ven, Devs.arHSM],
    isVencord: true,
    isModified: true,
    requiresRestart: true,
    settings,

    start() {
        if (!settings.store.youtubeDescription) return;
        addMessageAccessory("BetterYouTubeEmbeds", ({ message, channelId, messageId }) => {
            if (!settings.store.youtubeDescription || !Array.isArray(message.embeds)) return null;
            const rows: Equicord.UiNode[] = [];
            for (const [index, embed] of message.embeds.entries()) {
                if (embed?.type !== "video") continue;
                const description = embed.rawDescription || embed.description;
                if (typeof description !== "string" || !description) continue;
                if (description.length <= 20) {
                    rows.push({ type: "markdown", text: description });
                    continue;
                }
                const key = `${channelId}:${messageId}:${index}`;
                const expanded = expandedDescriptions.get(key) === description;
                if (!expanded) expandedDescriptions.delete(key);
                rows.push({
                    type: "row",
                    action: key,
                    children: [expanded
                        ? { type: "markdown", text: description }
                        : { type: "text", text: description.slice(0, 20).replace(/[\uD800-\uDBFF]$/, "") + "..." }],
                });
            }
            return rows;
        }, undefined, event => {
            const key = event.action;
            if (!key) return;
            const [channelId, messageId, index] = key.split(":");
            if (!expandedDescriptions.delete(key)) {
                const embed = MessageStore.getMessage(channelId, messageId)?.embeds?.[Number(index)];
                const description = embed?.rawDescription || embed?.description;
                if (embed?.type !== "video" || typeof description !== "string") return;
                if (expandedDescriptions.size >= 256) expandedDescriptions.delete(expandedDescriptions.keys().next().value!);
                expandedDescriptions.set(key, description);
            }
            updateMessage(channelId, messageId);
        });
    },

    stop() {
        removeMessageAccessory("BetterYouTubeEmbeds");
        expandedDescriptions.clear();
    },

    gateway: {
        READY() {
            expandedDescriptions.clear();
        },
        MESSAGE_DELETE({ channel_id, id }) {
            forgetMessage(channel_id, id);
        },
        MESSAGE_DELETE_BULK({ channel_id, ids }) {
            for (const id of ids ?? []) forgetMessage(channel_id, id);
        },
    },
});
