import { playAudio } from "@api/AudioPlayer";
import { sendGatewayPayload } from "@api/Gateway";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { GuildStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

let selfId: string | null = null;
let currentVoiceChannel: string | null = null;
let selfDeaf = false;
let serverDeaf = false;
let disconnect: { sent: boolean; } | undefined;

function previewExitSound(): void {
    const id = settings.store.soundId.trim();
    if (!id) return;
    playAudio(`https://cdn.discordapp.com/soundboard-sounds/${id}`, { volume: 50 });
}

const settings = definePluginSettings({
    soundGuildId: {
        type: OptionType.COMPONENT,
        default: "" as string,
        description: "Select the server containing the sound.",
        render: (): Equicord.UiNode => {
            const currentGuildId = settings.store.soundGuildId;
            const guilds = GuildStore.getGuilds();
            const options = [
                { label: "Select a server...", value: "" },
                ...guilds
                    .filter(g => typeof g?.id === "string")
                    .map(g => ({ label: String(g.name || g.id), value: String(g.id) }))
                    .sort((a, b) => a.label.localeCompare(b.label)),
            ];
            if (currentGuildId && !options.some(o => o.value === currentGuildId)) {
                options.push({ label: `Server (${currentGuildId})`, value: currentGuildId });
            }
            return {
                type: "stack",
                gap: 6,
                children: [
                    ...(guilds.length > 0
                        ? [{
                            type: "row" as const,
                            gap: 8,
                            children: [
                                { type: "text" as const, text: "Sound Server", size: 13, weight: 600, color: "muted" as const, width: 136 },
                                {
                                    type: "select" as const,
                                    id: "exit-guild-select",
                                    value: currentGuildId,
                                    grow: true,
                                    options,
                                    action: "setGuild",
                                },
                            ],
                        }]
                        : []),
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "text", text: "Sound Guild ID", size: 13, weight: 600, color: "muted", width: 136 },
                            {
                                type: "input",
                                id: "exit-guild-id",
                                value: currentGuildId,
                                placeholder: "Server ID (optional for default sounds)",
                                action: "setGuild",
                            },
                        ],
                    },
                ],
            };
        },
        onAction: (action, value) => {
            if (action === "setGuild") settings.store.soundGuildId = (value ?? "").trim();
        },
    },
    soundId: {
        type: OptionType.COMPONENT,
        default: "" as string,
        description: "Enter the ID of the sound you want to play.",
        render: (): Equicord.UiNode => {
            const currentSoundId = settings.store.soundId;
            return {
                type: "row",
                gap: 8,
                children: [
                    { type: "text", text: "Soundboard ID", size: 13, weight: 600, color: "muted", width: 136 },
                    {
                        type: "input",
                        id: "exit-sound-id",
                        value: currentSoundId,
                        placeholder: "Enter sound ID...",
                        action: "setSound",
                    },
                    {
                        type: "button",
                        id: "exit-preview",
                        label: "Preview",
                        tooltip: "Preview exit sound",
                        icon: "icons/Play.svg",
                        variant: "secondary",
                        size: "small",
                        disabled: !currentSoundId.trim(),
                        action: "preview",
                    },
                ],
            };
        },
        onAction: (action, value) => {
            if (action === "setSound") {
                settings.store.soundId = (value ?? "").trim();
            } else if (action === "preview") {
                previewExitSound();
            }
        },
    },
});

function openExitSoundModal(initialGuildId: string): void {
    let draftGuildId = initialGuildId || settings.store.soundGuildId.trim();
    let draftSoundId = settings.store.soundId.trim();

    const buildBody = (): Equicord.UiNode => {
        const guilds = GuildStore.getGuilds();
        const options = [
            { label: "Default / None", value: "" },
            ...guilds
                .filter(g => typeof g?.id === "string")
                .map(g => ({ label: String(g.name || g.id), value: String(g.id) }))
                .sort((a, b) => a.label.localeCompare(b.label)),
        ];
        if (draftGuildId && !options.some(o => o.value === draftGuildId)) {
            options.push({ label: `Server (${draftGuildId})`, value: draftGuildId });
        }
        return {
            type: "stack",
            gap: 8,
            children: [
                {
                    type: "text",
                    text: "Configure the soundboard sound played when you disconnect from voice.",
                    color: "muted",
                },
                ...(guilds.length > 0
                    ? [{
                        type: "row" as const,
                        gap: 8,
                        children: [
                            { type: "text" as const, text: "Sound Server", size: 13, weight: 600, color: "muted" as const, width: 120 },
                            {
                                type: "select" as const,
                                id: "exit-modal-guild-select",
                                value: draftGuildId,
                                grow: true,
                                options,
                                action: "set-guild",
                            },
                        ],
                    }]
                    : []),
                {
                    type: "row",
                    gap: 8,
                    children: [
                        { type: "text", text: "Sound Guild ID", size: 13, weight: 600, color: "muted", width: 120 },
                        {
                            type: "input",
                            id: "exit-modal-guild-id",
                            value: draftGuildId,
                            placeholder: "Server ID (optional for default sounds)",
                            action: "set-guild",
                        },
                    ],
                },
                {
                    type: "row",
                    gap: 8,
                    children: [
                        { type: "text", text: "Soundboard ID", size: 13, weight: 600, color: "muted", width: 120 },
                        {
                            type: "input",
                            id: "exit-modal-sound-id",
                            value: draftSoundId,
                            placeholder: "Enter soundboard sound ID...",
                            action: "set-sound",
                        },
                        {
                            type: "button",
                            id: "exit-modal-preview",
                            label: "Preview",
                            icon: "icons/Play.svg",
                            variant: "secondary",
                            size: "small",
                            disabled: !draftSoundId.trim(),
                            action: "preview",
                        },
                    ],
                },
            ],
        };
    };

    const modal = openModal({
        title: "Configure Global Exit Sound",
        size: "md",
        body: buildBody(),
        footer: [
            { id: "exit-modal-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
            { id: "exit-modal-save", label: "Save", variant: "primary", action: "save" },
        ],
        onAction(action, value) {
            if (action === "set-guild") {
                draftGuildId = (value ?? "").trim();
                modal.update({ body: buildBody() });
                return;
            }
            if (action === "set-sound") {
                draftSoundId = (value ?? "").trim();
                modal.update({ body: buildBody() });
                return;
            }
            if (action === "preview") {
                const id = draftSoundId.trim();
                if (!id) return;
                playAudio(`https://cdn.discordapp.com/soundboard-sounds/${id}`, { volume: 50 });
                return;
            }
            if (action === "cancel") {
                modal.close();
                return;
            }
            if (action === "save") {
                const id = draftSoundId.trim();
                if (!id) return;
                settings.store.soundId = id;
                settings.store.soundGuildId = draftGuildId.trim();
                modal.close();
            }
        },
    });
}

definePlugin({
    name: "ExitSounds",
    description: "Play soundboard sounds when you disconnect from voice.",
    authors: [Devs.prism],
    tags: ["Fun", "Voice"],
    settings,
    contextMenus: {
        "sound-button-context": (children, context) => {
            children.splice(1, 0, [{
                id: "set-global-exit-sound",
                label: "Set as global exit sound",
                onClick(event) {
                    const soundId = (context.soundId || event.value || "").trim();
                    const guildId = (context.guildId || event.guildId || "").trim();
                    if (!soundId) {
                        openExitSoundModal(guildId);
                        return;
                    }
                    settings.store.soundId = soundId;
                    settings.store.soundGuildId = guildId;
                },
            }]);
        },
    },

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") {
            selfId = me.id;
            const vs = VoiceStateStore.getVoiceStateForUser(selfId);
            currentVoiceChannel = typeof vs?.channel_id === "string" ? vs.channel_id : null;
            selfDeaf = Boolean(vs?.self_deaf);
            serverDeaf = Boolean(vs?.deaf);
        }
    },

    stop() {
        disconnect = undefined;
        selfId = null;
        currentVoiceChannel = null;
        selfDeaf = false;
        serverDeaf = false;
    },

    gatewaySendBefore: {
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            if (data?.channel_id !== null) {
                if (data?.channel_id && data.channel_id !== currentVoiceChannel) disconnect = undefined;
                if (typeof data?.self_deaf === "boolean") selfDeaf = data.self_deaf;
                return;
            }
            if (disconnect) return disconnect.sent ? undefined : false;
            const soundId = settings.store.soundId.trim();
            const guildId = settings.store.soundGuildId.trim();
            if (!soundId || !guildId || !currentVoiceChannel || selfDeaf || serverDeaf || data.self_deaf) return;
            const pending = { sent: false };
            disconnect = pending;
            const deferredPayload = { ...data };
            void RestAPI.post({
                url: `/channels/${currentVoiceChannel}/send-soundboard-sound`,
                body: { sound_id: soundId, source_guild_id: guildId },
            }).catch(() => {
                if (disconnect === pending) showToast?.("Oops! Something went wrong.", "critical");
            }).finally(() => {
                if (disconnect !== pending) return;
                pending.sent = true;
                sendGatewayPayload(4, deferredPayload);
            });
            return false;
        },
    },

    gateway: {
        READY(data: { user?: { id?: string; }; }) {
            disconnect = undefined;
            if (typeof data?.user?.id === "string") {
                selfId = data.user.id;
                const vs = VoiceStateStore.getVoiceStateForUser(selfId);
                currentVoiceChannel = typeof vs?.channel_id === "string" ? vs.channel_id : null;
                selfDeaf = Boolean(vs?.self_deaf);
                serverDeaf = Boolean(vs?.deaf);
            }
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; channel_id?: string | null; self_deaf?: boolean; deaf?: boolean; }) {
            if (!selfId) {
                const me = UserStore.getCurrentUser();
                if (typeof me?.id === "string") selfId = me.id;
            }
            if (!selfId || vs?.user_id !== selfId) return;
            const nextChannel = typeof vs.channel_id === "string" ? vs.channel_id : null;
            if (currentVoiceChannel !== nextChannel) disconnect = undefined;
            currentVoiceChannel = nextChannel;
            selfDeaf = Boolean(vs.self_deaf);
            serverDeaf = Boolean(vs.deaf);
        },
    },
});
