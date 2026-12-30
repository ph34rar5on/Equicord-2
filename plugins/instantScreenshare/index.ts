import { sendGatewayPayload } from "@api/Gateway";
import { addKeyListener, KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PermissionStore, UserStore, VoiceActions, VoiceStateStore, WindowStore } from "@api/Stores";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import { openGoLive, selfVoiceState, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    autoMute: {
        type: OptionType.BOOLEAN,
        description: "Automatically mute your microphone when joining a voice channel",
        default: false,
    },
    autoDeafen: {
        type: OptionType.BOOLEAN,
        description: "Automatically deafen when joining a voice channel (also mutes you)",
        default: false,
    },
    instantScreenshare: {
        type: OptionType.BOOLEAN,
        description: "Open the screen picker when joining a voice channel",
        default: true,
    },
    keybindScreenshare: {
        type: OptionType.BOOLEAN,
        description: "Enable the screenshare shortcut",
        default: false,
    },
    shortcut: {
        type: OptionType.STRING,
        description: "Shortcut to open the screen picker or stop a stream, for example Ctrl+Shift+S",
        default: "",
    },
    focusDiscord: {
        type: OptionType.BOOLEAN,
        description: "Only start screenshare with keybind when Discord is focused",
        default: true,
    },
    toolboxManagement: {
        type: OptionType.BOOLEAN,
        description: "Enable/Disable Instant Screenshare",
        default: true,
        hidden: true,
    },
});

let lastChannelId: string | null = null;
let requestedStream = false;
let streamKey: string | null = null;

function requestStream(channelId: string, join?: Record<string, any>): void {
    const channel = ChannelStore.getChannel(channelId);
    if (!channel || channel.type === 13) return;
    if (channel.type !== 1 && channel.type !== 3 && !PermissionStore.can(PermissionsBits.STREAM, channel)) return;
    if (!openGoLive) return;
    if (join) {
        requestedStream = true;
        const voice = selfVoiceState?.();
        if (settings.store.autoDeafen && !join.self_deaf && !voice?.deaf) {
            if (!voice || !VoiceActions.toggleSelfDeaf()) return;
        } else if (settings.store.autoMute && !join.self_mute && !join.self_deaf && !voice?.mute && !voice?.deaf) {
            if (!voice || !VoiceActions.toggleSelfMute()) return;
        }
    }
    if (openGoLive(channelId)) requestedStream = true;
}

function handleShortcut(event: KeyboardEvent) {
    if (!settings.store.keybindScreenshare || event.repeat || !settings.store.shortcut.trim()) return;
    const parts = settings.store.shortcut.toLowerCase().split("+").map(key => key.trim());
    const key = parts.pop();
    if (!key || key !== event.key.toLowerCase() || parts.some(part => !["ctrl", "shift", "alt", "meta"].includes(part))) return;
    if (parts.includes("ctrl") !== !!event.ctrlKey || parts.includes("shift") !== !!event.shiftKey
        || parts.includes("alt") !== !!event.altKey || parts.includes("meta") !== !!event.metaKey) return;
    if (event.textInputFocused !== false && !event.ctrlKey && !event.metaKey && !event.altKey) return;
    if (settings.store.focusDiscord && !WindowStore.isFocused()) return;
    const me = UserStore.getCurrentUser();
    if (!me?.id) return;
    const channelId = lastChannelId ?? VoiceStateStore.getVoiceStateForUser(me.id)?.channel_id;
    if (!channelId) return;
    if (streamKey) {
        if (streamKey.endsWith(`:${channelId}:${me.id}`)) sendGatewayPayload(19, { stream_key: streamKey });
        return;
    }
    requestStream(channelId);
}

definePlugin({
    name: "InstantScreenshare",
    description: "Open the Phoenix screen picker on voice join or by shortcut on Windows.",
    tags: ["Media", "Voice"],
    authors: [Devs.HAHALOSAH, Devs.thororen, EquicordDevs.mart],
    settings,

    toolboxActions: {
        "Instant Screenshare"() {
            settings.store.toolboxManagement = !settings.store.toolboxManagement;
            showToast?.(
                `Instant Screenshare ${settings.store.toolboxManagement ? "Enabled" : "Disabled"}`,
                "success",
            );
        },
    },

    start() {
        addKeyListener("keydown", handleShortcut, { passive: true });
    },

    stop() {
        removeKeyListener("keydown", handleShortcut);
        lastChannelId = null;
        requestedStream = false;
        streamKey = null;
    },

    gateway: {
        READY() {
            lastChannelId = null;
            requestedStream = false;
            streamKey = null;
        },
        STREAM_CREATE(data: Record<string, any>) {
            const me = UserStore.getCurrentUser();
            if (me?.id && typeof data?.stream_key === "string" && data.stream_key.endsWith(`:${me.id}`)) {
                streamKey = data.stream_key;
                requestedStream = true;
            }
        },
        STREAM_DELETE(data: Record<string, any>) {
            if (data?.stream_key === streamKey) streamKey = null;
        },
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            const me = UserStore.getCurrentUser();
            if (!me?.id || data?.user_id !== me.id) return;

            const channelId: string | null = data.channel_id ?? null;

            if (!channelId) {
                lastChannelId = null;
                requestedStream = false;
                streamKey = null;
                return;
            }

            if (channelId !== lastChannelId && !streamKey?.endsWith(`:${channelId}:${me.id}`)) streamKey = null;
            if (data.self_stream === true) {
                const guildId = data.guild_id ?? ChannelStore.getChannel(channelId)?.guild_id;
                streamKey = guildId ? `guild:${guildId}:${channelId}:${me.id}` : `call:${channelId}:${me.id}`;
                lastChannelId = channelId;
                requestedStream = true;
                return;
            }
            if (data.self_stream === false && streamKey?.endsWith(`:${channelId}:${me.id}`)) streamKey = null;
            lastChannelId = channelId;

            if (requestedStream || !settings.store.instantScreenshare || !settings.store.toolboxManagement || streamKey) return;
            requestStream(channelId, data);
        },
    },
});
