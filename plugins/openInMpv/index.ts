import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast, spawnMpv } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    openOnClick: {
        type: OptionType.BOOLEAN,
        description: "Open videos in mpv when clicked. Hold Alt, Shift, Ctrl or Meta to play them inline.",
        default: false,
    },
});

const DISCORD_MEDIA_HOSTS = new Set([
    "cdn.discordapp.com",
    "media.discordapp.net",
    "images-ext-1.discordapp.net",
    "images-ext-2.discordapp.net",
]);

const MEDIA_EXTENSION = /\.(?:mp4|m4v|webm|mov|mkv|ogv|avi)$/i;

function discordMediaUrl(value: unknown): string | undefined {
    if (typeof value !== "string") return;
    try {
        const url = new URL(value);
        if (url.protocol === "https:" && !url.username && !url.password && !url.port && DISCORD_MEDIA_HOSTS.has(url.hostname)) {
            return url.href;
        }
    } catch {
        return;
    }
}

function isMediaUrl(value: unknown): boolean {
    const href = discordMediaUrl(value);
    if (!href) return false;
    return MEDIA_EXTENSION.test(new URL(href).pathname);
}

function videos(message: Record<string, any> | undefined, attachmentId?: string) {
    const results = new Map<string, string>();
    if (!message) return results;
    const attachments: Record<string, any>[] = Array.isArray(message.attachments) ? message.attachments : [];
    for (const attachment of attachments) {
        if (attachmentId && attachment.id !== attachmentId) continue;
        const isTypedMedia = /^video\//.test(attachment.content_type ?? "");
        if (isTypedMedia || isMediaUrl(attachment.url) || isMediaUrl(attachment.proxy_url)) {
            const url = discordMediaUrl(attachment.url) ?? discordMediaUrl(attachment.proxy_url);
            if (url) results.set(url, attachment.filename || "Video " + (results.size + 1));
        }
    }
    if (attachmentId) return results;
    for (const embed of message.embeds ?? []) {
        if (embed.type === "gifv") continue;
        const url = discordMediaUrl(embed.video?.proxy_url) ?? discordMediaUrl(embed.video?.url);
        if (url && !results.has(url)) results.set(url, embed.title || "Video " + (results.size + 1));
    }
    return results;
}

function launchInMpv(url: string): void {
    try {
        if (!spawnMpv?.(url)) showToast?.("Failed to open mpv: Could not start mpv.", "critical");
    } catch (error) {
        showToast?.(`Failed to open mpv: ${error}`, "critical");
    }
}

function contextMenuPatch(groupId: string): NavContextMenuPatchCallback {
    return (children, { channelId, messageId, attachmentId }) => {
        if (!channelId || !messageId) return;
        const url = videos(MessageStore.getMessage(channelId, messageId), attachmentId).keys().next().value;
        if (!url) return;
        (findGroupChildrenByChildId(groupId, children) ?? children).push({
            id: "open-in-mpv",
            label: "Open in mpv",
            onClick: () => launchInMpv(url),
        });
    };
}

let picker: Equicord.CustomModalHandle | undefined;

definePlugin({
    name: "OpenInMpv",
    description: "Opens video attachments and embeds in mpv.",
    tags: ["Media"],
    authors: [EquicordDevs.greyxp1],
    settings,

    messagePopoverButton: {
        icon: "icons/Play.svg",
        render(message) {
            if (!videos(message).size) return null;
            return {
                label: "Open in mpv",
                icon: "icons/Play.svg",
                onClick() {
                    const items = [...videos(MessageStore.getMessage(message.channel_id, message.id))];
                    if (!items.length) return;
                    picker?.close();
                    picker = undefined;
                    if (items.length === 1) return launchInMpv(items[0][0]);
                    const modal = picker = openModal({
                        title: "Open in mpv",
                        body: {
                            type: "scroll", height: Math.min(items.length * 44, 352), gap: 4,
                            children: items.map(([, label], index) => ({
                                type: "button", id: "video-" + index, action: String(index), label,
                            })),
                        },
                        onAction(action) {
                            if (picker !== modal || !/^\d+$/.test(action)) return;
                            const url = items[Number(action)]?.[0];
                            if (!url) return;
                            picker = undefined;
                            modal.close();
                            if (videos(MessageStore.getMessage(message.channel_id, message.id)).has(url)) launchInMpv(url);
                        },
                        onClose() { if (picker === modal) picker = undefined; },
                    });
                },
            };
        },
    },

    stop() {
        picker?.close();
        picker = undefined;
    },

    contextMenus: {
        "message": contextMenuPatch("copy-link"),
        "image-context": contextMenuPatch("copy-native-link"),
        "attachment-link-context": contextMenuPatch("copy-native-link"),
    },
});
