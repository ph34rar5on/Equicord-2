import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { dispatchGatewayEvent } from "@api/Gateway";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin, { OptionType } from "@utils/types";

const SMALL_CAPS: Record<string, string> = {
    "ᴀ": "a", "ʙ": "b", "ᴄ": "c", "ᴅ": "d", "ᴇ": "e", "ꜰ": "f", "ɢ": "g", "ʜ": "h", "ɪ": "i", "ᴊ": "j",
    "ᴋ": "k", "ʟ": "l", "ᴍ": "m", "ɴ": "n", "ᴏ": "o", "ᴘ": "p", "ǫ": "q", "ʀ": "r", "ꜱ": "s", "ᴛ": "t",
    "ᴜ": "u", "ᴠ": "v", "ᴡ": "w", "x": "x", "ʏ": "y", "ᴢ": "z",
};

const THREAD_TYPES = new Set([10, 11, 12]);

const settings = definePluginSettings({
    ignoredChannels: {
        type: OptionType.STRING,
        description: "Comma separated list of channel IDs to leave untouched.",
        default: "",
        onChange: applyIgnored,
    },
});

function getIgnored(): Set<string> {
    const out = new Set<string>();
    for (const id of String(settings.store.ignoredChannels ?? "").split(",")) {
        const t = id.trim();
        if (t) out.add(t);
    }
    return out;
}

const lastDecoratedPayloads = new Map<string, { payload: any; cleaned: string; editorRestored?: boolean; }>();
let applied = new Set<string>();

function applyIgnored() {
    const ignored = getIgnored();
    for (const id of new Set([...ignored, ...applied])) {
        if (ignored.has(id) === applied.has(id)) continue;
        const channel = lastDecoratedPayloads.get(id)?.payload ?? ChannelStore.getChannel(id);
        if (!channel?.name) continue;
        try {
            dispatchGatewayEvent(THREAD_TYPES.has(channel.type) ? "THREAD_UPDATE" : "CHANNEL_UPDATE", channel);
        } catch (e) {
            log.warn(`CleanChannelName: could not update channel ${id} live: ${e}`);
        }
    }
    applied = ignored;
}

const patchChannelContextMenu: NavContextMenuPatchCallback = (children, { channelId }) => {
    if (!channelId) return;
    const list = Array.from(getIgnored());
    const isIgnored = list.includes(channelId);
    const group = findGroupChildrenByChildId("mark-channel-read", children) ?? children;
    group.push({
        id: "vc-clean-channel-name-ignore",
        label: "Keep Original Name",
        checked: isIgnored,
        onClick: () => {
            settings.store.ignoredChannels = (isIgnored ? list.filter(id => id !== channelId) : [...list, channelId]).join(",");
        },
    });
};

function computeClean(name: string, type: number): string {
    const separator = type === 2 || type === 4 ? " " : "-";
    const cleaned = name
        .normalize("NFKC")
        .replace(/[ᴀʙᴄᴅᴇꜰɢʜɪᴊᴋʟᴍɴᴏᴘǫʀꜱᴛᴜᴠᴡxʏᴢ]/g, m => SMALL_CAPS[m] ?? m)
        .replace(/[^ -~]?\p{Extended_Pictographic}[^ -~]?/gu, "")
        .replace(/-?\|-?/g, separator)
        .replace(/-?[^\p{Letter} -~]-?/gu, separator)
        .replace(/-+/g, "-")
        .replace(/(^-|-$)/g, "");
    return cleaned || name;
}

function cleanChannel(ch: any, ignored: Set<string>, guildId?: string, update = false): boolean {
    if (!ch || typeof ch.id !== "string") return false;
    const previous = update && lastDecoratedPayloads.get(ch.id);
    if (previous) {
        const metadata = previous.payload.thread_metadata;
        previous.payload = { ...previous.payload, ...ch };
        if (metadata && ch.thread_metadata) previous.payload.thread_metadata = { ...metadata, ...ch.thread_metadata };
    }
    if (typeof ch.name !== "string" || !ch.name) return false;
    const payload = previous ? previous.payload : { ...ch };
    if (guildId && !payload.guild_id) payload.guild_id = guildId;
    const cleaned = computeClean(ch.name, Number(payload.type) || 0);
    if (cleaned === ch.name) {
        lastDecoratedPayloads.delete(ch.id);
        return false;
    }
    lastDecoratedPayloads.set(ch.id, { payload, cleaned });
    if (ignored.has(ch.id)) return false;
    ch.name = cleaned;
    return true;
}

function cleanChannelList(list: any[] | undefined, ignored: Set<string>, guildId?: string): boolean {
    if (!Array.isArray(list)) return false;
    let changed = false;
    for (const ch of list) {
        if (cleanChannel(ch, ignored, guildId)) changed = true;
    }
    return changed;
}

function cleanGuild(g: any, ignored: Set<string>): boolean {
    const guildId = typeof g?.id === "string" ? g.id : undefined;
    const chChanged = cleanChannelList(g?.channels, ignored, guildId);
    const thChanged = cleanChannelList(g?.threads, ignored, guildId);
    return chChanged || thChanged;
}

function forget(data: any) {
    if (typeof data?.id === "string") lastDecoratedPayloads.delete(data.id);
}

definePlugin({
    name: "CleanChannelName",
    description: "Remove emoji and decoration from channel names. Reverts to the original while you're editing the channel.",
    authors: [Devs.AutumnVN],
    tags: ["Appearance", "Customisation", "Chat", "Emotes", "Servers"],
    settings,

    contextMenus: {
        "channel-context": patchChannelContextMenu,
        "thread-context": patchChannelContextMenu,
    },

    start() {
        applied = getIgnored();
    },

    stop() {
        lastDecoratedPayloads.clear();
    },

    onBeforeRestRequest(req) {
        if (req.method !== "PATCH" || !req.body || typeof req.body !== "object") return;
        const id = /^\/channels\/(\d+)(?:\?|$)/.exec(req.url)?.[1];
        if (!id || getIgnored().has(id)) return;
        const channel = lastDecoratedPayloads.get(id);
        if (channel && !channel.editorRestored && req.body.name === channel.cleaned) req.body.name = channel.payload.name;
    },

    gatewayBefore: {
        "equicord:channel-settings-name"({ channelId, name }: { channelId: string; name: string; }) {
            const channel = lastDecoratedPayloads.get(channelId);
            if (!channel || channel.cleaned !== name || getIgnored().has(channelId)) return;
            channel.editorRestored = false;
            return { channelId, name: channel.payload.name };
        },
        READY(data: any) {
            lastDecoratedPayloads.clear();
            const ignored = getIgnored();
            let changed = false;
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (cleanGuild(g, ignored)) changed = true;
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(data: any) {
            if (cleanGuild(data, getIgnored())) return data;
        },
        CHANNEL_CREATE(data: any) {
            if (cleanChannel(data, getIgnored())) return data;
        },
        CHANNEL_UPDATE(data: any) {
            if (cleanChannel(data, getIgnored(), data.guild_id, true)) return data;
        },
        THREAD_CREATE(data: any) {
            if (cleanChannel(data, getIgnored())) return data;
        },
        THREAD_UPDATE(data: any) {
            if (cleanChannel(data, getIgnored(), data.guild_id, true)) return data;
        },
        THREAD_LIST_SYNC(data: any) {
            const guildId = typeof data?.guild_id === "string" ? data.guild_id : undefined;
            if (cleanChannelList(data?.threads, getIgnored(), guildId)) return data;
        },
    },

    gateway: {
        "equicord:channel-settings-name"({ channelId, name }: { channelId: string; name: string; }) {
            const channel = lastDecoratedPayloads.get(channelId);
            if (channel && channel.payload.name === name) channel.editorRestored = true;
        },
        GUILD_DELETE({ id, unavailable }) {
            if (!id || unavailable) return;
            for (const [channelId, { payload }] of lastDecoratedPayloads) {
                if (payload.guild_id === id) lastDecoratedPayloads.delete(channelId);
            }
        },
        CHANNEL_DELETE: forget,
        THREAD_DELETE: forget,
    },
});
