import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { PresenceStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

interface Activity {
    name: string;
    url?: string | null;
    application_id?: string;
    session_id?: string;
    buttons?: string[];
}

let removeItem: (() => void) | undefined;

function copyUrl(url: string | undefined) {
    if (!url) showToast?.("This status has no URL to copy.", "danger");
    else if (copyToClipboard?.(url)) showToast?.("Copied URL", "success");
}

// The gateway only sends the labels of the buttons.
async function copyButtonUrl(userId: string, { session_id, application_id }: Activity, index: number) {
    try {
        const { body } = await RestAPI.get<{ button_urls?: string[]; } | null>(
            `/users/${userId}/sessions/${session_id}/activities/${application_id}/metadata`);
        copyUrl(body?.button_urls?.[index]);
    } catch {
        showToast?.("Could not load the URL of this status.", "danger");
    }
}

function urlItems(userId: string): Equicord.ContextMenuChildItem[] {
    const activities: Activity[] = PresenceStore.getPresence(userId)?.activities ?? [];
    return activities.flatMap((activity, i) => {
        const items: Equicord.ContextMenuChildItem[] = [];
        const { name, url, application_id, session_id, buttons } = activity;
        if (url) items.push({ id: `copy-status-url-${i}`, label: name, onClick: () => copyUrl(url) });
        if (application_id && session_id) {
            buttons?.forEach((label, index) => items.push({
                id: `copy-status-url-${i}-${index}`,
                label: `${name}: ${label}`,
                onClick: () => void copyButtonUrl(userId, activity, index),
            }));
        }
        return items;
    });
}

definePlugin({
    name: "CopyStatusUrls",
    description: "Copy the users status url when you right-click it",
    tags: ["Activity", "Utility"],
    authors: [Devs.sadan],

    start() {
        removeItem = addContextMenuItem("user-context", {
            id: "copy-status-urls",
            label: "Copy Status URL",
            icon: "icons/Link.svg",
            render({ userId }) {
                const children = userId ? urlItems(userId) : [];
                return children.length ? { children } : null;
            },
        });
    },

    stop() {
        removeItem?.();
        removeItem = undefined;
    },
});
