import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_WELCOME_STICKER_ID = "749054660769218631";

const settings = definePluginSettings({
    greetMode: {
        type: OptionType.SELECT,
        options: [
            { label: "Greet (you can only greet 3 times)", value: "Greet", default: true },
            { label: "Normal Message (you can greet spam)", value: "Message" },
        ],
        description: "Choose the greet mode",
    },
}).withPrivateSettings<{
    multiGreetChoices?: string[];
    unholyMultiGreetEnabled?: boolean;
}>();

const cleanups: (() => void)[] = [];

function readConfiguredChoices(): string[] {
    const raw = settings.store.multiGreetChoices as unknown;
    const list = Array.isArray(raw)
        ? raw.map(v => String(v).trim()).filter(Boolean)
        : typeof raw === "string"
            ? raw.split(/[\s,]+/).map(v => v.trim()).filter(Boolean)
            : [];
    const deduped = [...new Set(list)];
    return raw == null ? [DEFAULT_WELCOME_STICKER_ID] : deduped;
}

function sendStickers(channelId: string, stickerIds: string[], replyId: string) {
    const base = `/channels/${channelId}/messages`;
    if (settings.store.greetMode !== "Message" && stickerIds.length === 1) {
        return RestAPI.post({ url: `${base}/${replyId}/greet`, body: { sticker_ids: stickerIds } });
    }
    const guildId = ChannelStore.getChannel(channelId)?.guild_id;
    return RestAPI.post({
        url: base,
        body: {
            content: "", tts: false, sticker_ids: stickerIds,
            message_reference: { type: 0, channel_id: channelId, message_id: replyId, ...(guildId ? { guild_id: guildId } : {}) },
            allowed_mentions: { parse: [], replied_user: true },
        },
    });
}

// Stable 2.0.102170 welcome sticker descriptions in client order.
const welcome = [
    { value: DEFAULT_WELCOME_STICKER_ID, label: "Wumpus waves hello" },
    { value: "751606379340365864", label: "Nelly peeks around a wall and waves hello" },
    { value: "754108890559283200", label: "Clyde cheerfully waving" },
    { value: "781291131828699156", label: "Choco waves in greeting" },
    { value: "816087792291282944", label: "Doggo spins and greets you" },
    { value: "819128604311027752", label: "Peach raising her arms in distress" },
];

let panel: { modal: Equicord.CustomModalHandle; channelId: string; messageId: string; } | undefined;

function closePicker() {
    const current = panel;
    panel = undefined;
    current?.modal.close();
}

function pickGreeting(channelId: string, messageId: string) {
    closePicker();
    let multi = !!settings.store.unholyMultiGreetEnabled;
    let choices = readConfiguredChoices().filter(id => welcome.some(s => s.value === id)).slice(0, 3);
    let sending = false;
    const body = (): Equicord.UiNode => {
        const children: Equicord.UiNode[] = [
            { type: "tabs", active: settings.store.greetMode, action: "mode", items: [
                { id: "Greet", label: "Greet" }, { id: "Message", label: "Normal message" },
            ] },
            ...welcome.map(({ value, label }) => ({
                type: "button" as const, id: "greet-" + value, action: "greet-" + value, label: label.split(" ")[0], disabled: sending,
            })),
            { type: "switch", id: "multi", label: "Unholy Multi-Greet", value: multi, action: "multi" },
        ];
        if (multi) {
            for (const { value, label } of welcome) {
                const checked = choices.includes(value);
                children.push({ type: "switch", id: value, label: label.split(" ")[0], value: checked, disabled: !checked && choices.length >= 3, action: value });
            }
            children.push({ type: "button", id: "send", action: "send", variant: "primary", label: "Send Greets", disabled: sending || !choices.length });
        }
        return { type: "stack", gap: 8, children };
    };
    const modal: Equicord.CustomModalHandle = openModal({
        title: "Reply with greet sticker", body: body(),
        async onAction(action, value) {
            if (panel?.modal !== modal || sending) return;
            if (action === "mode" && (value === "Greet" || value === "Message")) settings.store.greetMode = value;
            else if (action === "multi" && typeof value === "boolean") settings.store.unholyMultiGreetEnabled = multi = value;
            else if (multi && welcome.some(s => s.value === action) && typeof value === "boolean") {
                if (value && choices.length < 3 && !choices.includes(action)) choices.push(action);
                if (!value) choices = choices.filter(id => id !== action);
                settings.store.multiGreetChoices = choices.slice();
            } else {
                const single = welcome.find(s => "greet-" + s.value === action);
                if (!single && (action !== "send" || !multi || !choices.length)) return;
                if (MessageStore.getMessage(channelId, messageId)?.deleted) return closePicker();
                sending = true;
                modal.update({ body: body() });
                try {
                    await sendStickers(channelId, single ? [single.value] : choices, messageId);
                    if (panel?.modal === modal) closePicker();
                    return;
                } catch {
                    if (panel?.modal !== modal) return;
                    sending = false;
                    showToast?.("Could not send greeting.", "critical");
                }
            }
            modal.update({ body: body() });
        },
        onClose() {
            if (panel?.modal === modal) panel = undefined;
        },
    });
    panel = { modal, channelId, messageId };
}

definePlugin({
    name: "GreetStickerPicker",
    description: "Choose welcome stickers from the message menu to greet or reply.",
    tags: ["Emotes", "Customisation"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    gateway: {
        MESSAGE_DELETE(data: { channel_id: string; id: string }) {
            if (panel && panel.channelId === data.channel_id && panel.messageId === data.id) closePicker();
        },
        MESSAGE_DELETE_BULK(data: { channel_id: string; ids: string[] }) {
            if (panel && panel.channelId === data.channel_id && data.ids.includes(panel.messageId)) closePicker();
        },
    },

    start() {
        cleanups.push(
            addContextMenuItem("message", {
                id: "greet-with-sticker",
                label: "Reply with greet sticker",
                icon: "icons/Sticker.svg",
                render({ channelId, messageId }) {
                    return channelId && messageId && !MessageStore.getMessage(channelId, messageId)?.deleted ? {} : null;
                },
                onClick(event) {
                    const { channelId, messageId } = event;
                    if (!channelId || !messageId || MessageStore.getMessage(channelId, messageId)?.deleted) return;
                    pickGreeting(channelId, messageId);
                },
            }),
        );
    },

    stop() {
        closePicker();
        while (cleanups.length) cleanups.pop()?.();
    },
});
