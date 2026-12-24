import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { addUserAreaButton, openUserAreaButtonMenu, updateUserAreaButton } from "@api/UserArea";
import { getCachedUser } from "@api/Users";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BUTTON_ID = "whos-watching";

interface Stream {
    stream_key: string;
    viewer_ids?: string[];
}

const settings = definePluginSettings({
    showPanel: {
        description: "Show spectators under screenshare panel",
        type: OptionType.BOOLEAN,
        default: true,
        onChange: syncButton,
    },
});

let viewers: string[] | undefined;
let removeButton: (() => void) | undefined;

function isOwnStream(streamKey: string) {
    const me = UserStore.getCurrentUser()?.id;
    return Boolean(me) && streamKey.split(":").pop() === me;
}

function viewerName(id: string) {
    const user = UserStore.getUser(id);
    if (user) return user.global_name || user.username;
    const cached = getCachedUser(id);
    return cached?.globalName || cached?.username || "Unknown User";
}

function syncButton() {
    if (!viewers || !settings.store.showPanel) {
        removeButton?.();
        removeButton = undefined;
        return;
    }
    const state = {
        icon: "icons/Eye.svg",
        tooltip: viewers.length ? `${viewers.length} watching: ${viewers.map(viewerName).join(", ")}` : "No spectators",
    };
    if (removeButton) {
        updateUserAreaButton(BUTTON_ID, state);
        return;
    }
    removeButton = addUserAreaButton(BUTTON_ID, {
        ...state,
        onClick() {
            openUserAreaButtonMenu(BUTTON_ID, viewers?.length
                ? viewers.map(id => ({ id: `viewer-${id}`, label: viewerName(id), disabled: true }))
                : [{ id: "no-viewers", label: "No spectators", disabled: true }]);
        },
    });
}

function onStream({ stream_key, viewer_ids }: Stream) {
    if (!viewer_ids || !isOwnStream(stream_key)) return;
    viewers = viewer_ids;
    syncButton();
}

function clear() {
    viewers = undefined;
    syncButton();
}

definePlugin({
    name: "WhosWatching",
    description: "Hover over the screenshare icon to view what users are watching your stream",
    tags: ["Activity"],
    authors: [EquicordDevs.Fres, Devs.thororen],
    settings,
    stop: clear,

    gateway: {
        READY: clear,
        STREAM_CREATE: onStream,
        STREAM_UPDATE: onStream,
        STREAM_DELETE({ stream_key }: Stream) {
            if (isOwnStream(stream_key)) clear();
        },
    },
});
