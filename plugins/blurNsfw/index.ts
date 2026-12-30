import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { mediaHoverBlur } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const hoverBlur = mediaHoverBlur?.() ?? false;

const settings = definePluginSettings({
    blurAmount: {
        type: OptionType.NUMBER,
        description: "Blur Amount (in pixels)",
        default: 10,
        min: 0,
    },
    blurAllChannels: {
        type: OptionType.BOOLEAN,
        description: "Blur attachments in all channels (not just NSFW)",
        default: false,
    },
    ignoredChannels: {
        type: OptionType.STRING,
        description: "List of channel IDs to not blur attachments in, separated by a space or comma",
        default: "",
        multiline: true,
    },
});

function getBlurPx(): number {
    const raw = Number(settings.store.blurAmount);
    return Number.isFinite(raw) ? Math.max(0, raw) : 10;
}

function getIgnoredChannelIds(): Set<string> {
    const out = new Set<string>();
    for (const token of String(settings.store.ignoredChannels ?? "").split(/[\s,]+/)) {
        const id = token.trim();
        if (id) out.add(id);
    }
    return out;
}

function spoilerAttachments(msg: Record<string, any>, forwarded = false): Record<string, any> | undefined {
    if (!msg || hoverBlur) return;
    if (!forwarded) {
        const id = msg.channel_id;
        if (!id || getBlurPx() <= 0) return;
        const channel = ChannelStore.getChannel(id);
        const parent = channel?.parent_id;
        if (!settings.store.blurAllChannels && !channel?.nsfw && !(parent && ChannelStore.getChannel(parent)?.nsfw)) return;
        const ignored = getIgnoredChannelIds();
        if (ignored.has(id) || (parent && ignored.has(parent))) return;
    }
    const patch: Record<string, any> = {};
    if (Array.isArray(msg.attachments)) {
        for (const [index, att] of msg.attachments.entries()) {
            if (typeof att?.filename !== "string" || att.filename.startsWith("SPOILER_")) continue;
            if (!/^(image|video)\//i.test(att.content_type ?? "") && !/\.(?:a?png|jpe?g|jfif|gif|webp|avif|heic|heif|bmp|mp4|mov|webm|m4v|mkv)$/i.test(att.filename)) continue;
            patch.attachments ??= [...msg.attachments];
            patch.attachments[index] = { ...att, filename: `SPOILER_${att.filename}` };
        }
    }
    if (Array.isArray(msg.message_snapshots)) {
        for (const [index, snapshot] of msg.message_snapshots.entries()) {
            const inner = spoilerAttachments(snapshot?.message, true);
            if (!inner) continue;
            patch.message_snapshots ??= [...msg.message_snapshots];
            patch.message_snapshots[index] = { ...snapshot, message: { ...snapshot.message, ...inner } };
        }
    }
    if (patch.attachments || patch.message_snapshots) return patch;
}

definePlugin({
    name: "BlurNSFW",
    description: hoverBlur ? "Blur attachments in NSFW channels until hovered" : "Obscure media in NSFW channels until clicked",
    tags: ["Privacy", "Appearance"],
    authors: [Devs.Ven],
    isVencord: true,
    isModified: true,
    settings,

    renderMessageAccessory({ message, channelId, messageId }) {
        const patch = spoilerAttachments(message);
        if (patch) updateMessage(channelId, messageId, patch);
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            const patch = spoilerAttachments(data);
            if (patch) return { ...data, ...patch };
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            const patch = spoilerAttachments(data);
            if (patch) return { ...data, ...patch };
        },
    },
});
