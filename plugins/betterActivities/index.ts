import { RestAPI } from "@api/RestAPI";
import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface ActivityButton {
    userId: string;
    sessionId?: string;
    activityId?: string;
    index: number;
    url?: string;
}

let generation = 0;

const settings = definePluginSettings({
    memberList: {
        type: OptionType.BOOLEAN,
        description: "Show activity icons in the member list",
        default: true,
        restartNeeded: true,
    },
    iconSize: {
        type: OptionType.SLIDER,
        description: "Size of the activity icons",
        markers: [10, 15, 20],
        stickToMarkers: false,
        default: 15,
    },
    specialFirst: {
        type: OptionType.BOOLEAN,
        description: "Show special activities first (Currently Spotify and Twitch)",
        default: true,
        restartNeeded: false,
    },
    renderGifs: {
        type: OptionType.BOOLEAN,
        description: "Allow rendering GIFs",
        default: true,
        restartNeeded: false,
    },
    removeGameActivityStatus: {
        type: OptionType.BOOLEAN,
        description: "Remove game activity icon and status",
        default: false,
        restartNeeded: true,
    },
    divider: {
        type: OptionType.COMPONENT,
        description: "",
        render(): Equicord.UiNode {
            return { type: "divider" };
        },
    },
    userPopout: {
        type: OptionType.BOOLEAN,
        description: "Show all activities in the profile popout/sidebar",
        default: true,
        restartNeeded: true,
    },
    hideTooltip: {
        type: OptionType.BOOLEAN,
        description: "Hides activities in various places",
        default: true,
    },
    allActivitiesStyle: {
        type: OptionType.SELECT,
        description: "Style for showing all activities",
        options: [
            { default: true, label: "Carousel", value: "carousel" },
            { label: "List", value: "list" },
        ],
    },
});

migratePluginSettings("BetterActivities", "MemberListActivities");
definePlugin({
    name: "BetterActivities",
    description: "Shows activity icons in the member list and allows showing all activities",
    tags: ["Activity"],
    authors: [Devs.D3SOX, Devs.Arjix, Devs.AutumnVN, Devs.thororen],
    settings,

    stop() {
        generation++;
    },

    gateway: {
        async "equicord:activity-button"({ userId, sessionId, activityId, index, url }: ActivityButton) {
            const token = ++generation;
            if (!url && /^\d+$/.test(userId) && sessionId && activityId
                && /^[\w-]+$/.test(sessionId) && /^[\w-]+$/.test(activityId) && Number.isSafeInteger(index) && index >= 0) {
                const result = await RestAPI.get<{ button_urls?: string[]; }>({
                    url: `/users/${userId}/sessions/${sessionId}/activities/${activityId}/metadata`,
                }).catch(() => null);
                if (token !== generation) return;
                url = result?.body?.button_urls?.[index];
            }
            const link = typeof url === "string" && /^https?:\/\/[^\s\\]+$/i.test(url) && URL.parse(url);
            if (!link || !link.hostname || link.username || link.password) {
                showToast?.("Activity link unavailable", "danger");
                return;
            }
            confirmAction({
                title: "Open external link?",
                body: link.href,
                confirmText: "Open",
                onConfirm() {
                    if (generation === token) openExternal?.(link.href);
                },
            });
        },
    },
});
