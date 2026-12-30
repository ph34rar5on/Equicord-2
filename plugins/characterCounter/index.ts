import { addChatBarButton, removeChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import { DraftStore, DraftType, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { setCharacterCounter } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const BUTTON_ID = "vc-charCounter-counter";

const settings = definePluginSettings({
    colorEffects: {
        type: OptionType.BOOLEAN,
        description: "Enable yellow/red colouring as you get closer to the character limit",
        default: true,
        onChange: () => {
            if (native) setCharacterCounter?.(settings.store.colorEffects);
            else refreshCounter();
        },
    },
});

let native = false;
let selection = 0;
let selectionChannel: string | null = null;

function refreshCounter() {
    const channelId = SelectedChannelStore.getChannelId();
    syncCounter(channelId, undefined, channelId === selectionChannel ? selection : 0);
}

function syncCounter(channelId = SelectedChannelStore.getChannelId(), length?: number, selected = 0) {
    if (native) return;
    length ??= channelId ? DraftStore.getDraft(channelId, DraftType.ChannelMessage).length : 0;
    selectionChannel = channelId;
    selection = Math.min(selected, length);
    if (!length) {
        removeChatBarButton(BUTTON_ID);
        return;
    }
    const charMax = UserStore.getCurrentUser()?.premium_type === 2 ? 4000 : 2000;
    const percentage = length / charMax * 100;
    const color = !settings.store.colorEffects ? "#b5bac1" : percentage < 50 ? "muted" : percentage < 75 ? "warn" : percentage < 90 ? "#f57731" : "danger";
    const count = { type: "text", text: `${selection ? "/" : ""}${length}/${charMax}`, size: 12, color } as const;
    addChatBarButton(BUTTON_ID, {
        chat: "main",
        node: selection ? {
            type: "row",
            gap: 0,
            children: [{ type: "text", text: String(selection), size: 12, color: "brand" }, count],
        } : count,
    });
}

function updateCounter({ channelId, draft, length, selected }: { channelId: string; draft?: string; length?: number; selected?: number; }) {
    if (channelId === SelectedChannelStore.getChannelId()) syncCounter(channelId, draft?.length ?? length, selected);
}

definePlugin({
    name: "CharacterCounter",
    description: "Adds a character counter to the chat input",
    tags: ["Utility"],
    authors: [Devs.thororen, Devs.creations],
    isVencord: true,
    settings,

    start() {
        native = setCharacterCounter?.(settings.store.colorEffects) ?? false;
        syncCounter();
    },

    stop() {
        if (native) setCharacterCounter?.(null);
        native = false;
        removeChatBarButton(BUTTON_ID);
    },

    gateway: {
        READY() {
            syncCounter();
        },
        "equicord:draft-change": updateCounter,
        "equicord:draft-selection": updateCounter,
        USER_UPDATE: refreshCounter,
        "equicord:channel-select"({ channelId }: { channelId: string; }) {
            syncCounter(channelId, undefined, channelId === selectionChannel ? selection : 0);
        },
    },
});
