import { RestAPI } from "@api/RestAPI";
import { PresenceStore, UserStore } from "@api/Stores";
import { addSurfacePropsProvider } from "@api/SurfaceClasses";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

function isLink(url: unknown): url is string {
    if (typeof url !== "string" || !/^https?:\/\//i.test(url) || !URL.canParse(url)) return false;
    const parsed = new URL(url);
    return !parsed.username && !parsed.password;
}

let removeProvider: (() => void) | undefined;

function activitiesFor(userId: string): Record<string, any>[] {
    const activities = PresenceStore.getPresence(userId)?.activities
        ?? (userId === UserStore.getCurrentUser()?.id ? PresenceStore.getStatus()?.activities : undefined);
    return Array.isArray(activities) ? activities : [];
}

function activityButtons(userId: string, activity: Record<string, any>) {
    const urls = Array.isArray(activity.metadata?.button_urls) ? activity.metadata.button_urls : [];
    const buttons = Array.isArray(activity.buttons) ? activity.buttons : [];
    const path = [userId, activity.session_id, activity.id].every(id => typeof id === "string" && /^[\w-]+$/.test(id))
        ? `/users/${userId}/sessions/${activity.session_id}/activities/${activity.id}/metadata`
        : null;
    return Array.from({ length: Math.max(urls.length, buttons.length) }, (_, index) => {
        const button = buttons[index];
        const cached = isLink(urls[index]) ? urls[index] : button?.url;
        const name = typeof button === "string" ? button : button?.label;
        if (!isLink(cached) && (!path || !name)) return null;
        return {
            label: [activity.name, name || "Button " + (index + 1)].filter(Boolean).join(" · "),
            async onClick() {
                const current = () => activitiesFor(userId).some(entry =>
                    entry && entry.id === activity.id && entry.session_id === activity.session_id
                    && entry.application_id === activity.application_id && entry.name === activity.name
                    && JSON.stringify(entry.buttons?.[index]) === JSON.stringify(button)
                    && entry.metadata?.button_urls?.[index] === urls[index]);
                if (!removeProvider || !current()) return;
                let url = cached;
                if (!isLink(url) && path) {
                    const result = await RestAPI.get<{ button_urls?: string[]; }>({ url: path }).catch(() => null);
                    if (!removeProvider || !current()) return;
                    url = result?.ok === false ? undefined : result?.body?.button_urls?.[index];
                }
                if (isLink(url) && copyToClipboard?.(url)) showToast?.("Copied URL", "success");
                else showToast?.("Could not copy URL", "danger");
            },
        };
    });
}

function addStatusUrls(children: Equicord.ContextMenuChildren, { userId, applicationId, activityId }: Equicord.ContextMenuContext) {
    if (!userId && activityId) userId = PresenceStore.getPresenceByActivity(activityId)?.user_id;
    if (!userId) return;
    const links: Equicord.ContextMenuChildItem[] = [];
    for (const activity of activitiesFor(userId)) {
        if (!activity) continue;
        if (activityId && activity.id !== activityId) continue;
        if (applicationId && activity.application_id !== applicationId) continue;
        for (const button of activityButtons(userId, activity)) {
            if (button) links.push({ id: "copy-status-url-" + links.length, ...button });
        }
    }
    if (!links.length) return;
    children.push([{
        id: "copy-status-url",
        label: "Copy Activity URL",
        ...(links.length === 1 ? { onClick: links[0].onClick } : { children: links }),
    }]);
}

definePlugin({
    name: "CopyStatusUrls",
    description: "Right-click an activity button or use the user menu to copy its URL",
    tags: ["Activity", "Utility"],
    authors: [Devs.sadan],

    contextMenus: {
        "user-profile-actions": addStatusUrls,
        "user-context": addStatusUrls,
        "activity-context": addStatusUrls,
    },

    start() {
        removeProvider = addSurfacePropsProvider("base", () => ({
            onMouseDownCapture(event) {
                if (event.button !== 2) return;
                for (const element of event.composedPath()) {
                    const match = /(?:^|\.k)activity-button-([\w:-]+)-(\d+)(?:\.|$)/.exec(element.nativeId ?? "");
                    if (!match) continue;
                    const { left, top, right, bottom } = element.getBoundingClientRect();
                    if (event.clientX < left || event.clientX >= right || event.clientY < top || event.clientY >= bottom) continue;
                    const presence = PresenceStore.getPresenceByActivity(match[1]);
                    if (!presence?.user_id || !Array.isArray(presence.activities)) return;
                    const activities = presence.activities.filter(activity => activity?.id === match[1]);
                    if (activities.length !== 1) return;
                    const button = activityButtons(presence.user_id, activities[0])[Number(match[2])];
                    if (!button) return;
                    event.preventDefault();
                    event.stopPropagation();
                    void button.onClick();
                    return;
                }
            },
        }));
    },

    stop() {
        removeProvider?.();
        removeProvider = undefined;
    },
});
