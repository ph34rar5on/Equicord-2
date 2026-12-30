import { addContextMenuItem, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { GuildStore } from "@api/Stores";
import { getLegacyUserSetting, getUserSettingLazy } from "@api/UserSettings";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

interface FolderEntry {
    id?: { value: string; } | string | number;
    name?: { value: string; } | string;
    guildIds?: string[];
    guild_ids?: string[];
}

interface GuildNotifState {
    muted: boolean;
    message_notifications: number;
    suppress_everyone: boolean;
    suppress_roles: boolean;
}

const enum UserNotificationSetting {
    ALL_MESSAGES = 0,
    ONLY_MENTIONS = 1,
    NO_MESSAGES = 2,
}

const NOTIFICATION_LABELS: Record<number, string> = {
    [UserNotificationSetting.ALL_MESSAGES]: "All Messages",
    [UserNotificationSetting.ONLY_MENTIONS]: "Only @mentions",
    [UserNotificationSetting.NO_MESSAGES]: "Nothing",
};

const guildSettings = new Map<string, GuildNotifState>();
const removeItems: (() => void)[] = [];
const muteActions = [
    { id: "vc-folderNotifications-muteFolder", label: "Mute Folder", muted: true },
    { id: "vc-folderNotifications-unmuteFolder", label: "Unmute Folder", muted: false },
];
let generation = 0;

function getState(guildId: string): GuildNotifState {
    return guildSettings.get(guildId) ?? {
        muted: false,
        message_notifications: UserNotificationSetting.ONLY_MENTIONS,
        suppress_everyone: false,
        suppress_roles: false,
    };
}

function ingestEntry(entry: Record<string, any> | undefined): void {
    if (!entry || typeof entry !== "object" || !entry.guild_id) return;
    const id = String(entry.guild_id);
    const prev = getState(id);
    guildSettings.set(id, {
        muted: typeof entry.muted === "boolean" ? entry.muted : prev.muted,
        message_notifications: typeof entry.message_notifications === "number" ? entry.message_notifications : prev.message_notifications,
        suppress_everyone: typeof entry.suppress_everyone === "boolean" ? entry.suppress_everyone : prev.suppress_everyone,
        suppress_roles: typeof entry.suppress_roles === "boolean" ? entry.suppress_roles : prev.suppress_roles,
    });
}

function findFolder({ guildId, folderId }: { guildId?: string; folderId?: string; }) {
    const proto = getUserSettingLazy<FolderEntry[]>("guildFolders", "folders").getSetting();
    const folders = proto?.length ? proto : getLegacyUserSetting<FolderEntry[]>("guild_folders", []);
    if (!Array.isArray(folders)) return null;
    for (const folder of folders) {
        const ids = (folder?.guildIds ?? folder?.guild_ids ?? []).map(String);
        const rawId = typeof folder?.id === "object" ? folder.id?.value : folder?.id;
        if (rawId == null || !/^-?\d+$/.test(String(rawId))) continue;
        const id = BigInt.asUintN(64, BigInt(rawId)).toString();
        if (id === "0" || (folderId ? id !== folderId : !guildId || !ids.includes(guildId))) continue;
        const rawName = typeof folder?.name === "object" ? folder.name?.value : folder?.name;
        return {
            id,
            name: typeof rawName === "string" && rawName.trim() ? rawName.trim() : "1 folder",
            guildIds: ids,
        };
    }
    return null;
}

async function patchGuilds(session: number, guildIds: string[], patch: Partial<GuildNotifState>, folderName: string): Promise<void> {
    let changed = 0;
    for (const guildId of new Set(guildIds)) {
        if (session !== generation) return;
        const current = getState(guildId);
        if (Object.entries(patch).every(([key, value]) => current[key as keyof GuildNotifState] === value)) continue;
        try {
            await RestAPI.patch({ url: `/users/@me/guilds/${guildId}/settings`, body: patch });
            if (session !== generation) return;
            ingestEntry({ guild_id: guildId, ...patch });
            changed++;
        } catch {
            if (session !== generation) return;
        }
    }
    const label = patch.muted == null ? "Updated notification settings for" : patch.muted ? "Muted" : "Unmuted";
    showToast?.(`${label} ${changed} servers in ${folderName}`, changed > 0 ? "success" : "info");
}

function muteRow(folder: ReturnType<typeof findFolder>, muted: boolean) {
    if (!folder?.guildIds.some(id => getState(id).muted !== muted)) return null;
    const session = generation;
    const folderId = folder.id;
    return {
        onClick(event: Equicord.UiClickEvent) {
            if (session !== generation || (event.target === "folder-context" && event.folderId !== folderId)) return;
            const current = findFolder({ folderId });
            if (current) void patchGuilds(session, current.guildIds, { muted }, current.name);
        },
    };
}

const notificationSettingsContext: NavContextMenuPatchCallback = (children, { guildId }) => {
    if (!guildId) return;
    const folder = findFolder({ guildId });
    if (!folder || folder.guildIds.length === 0) return;

    const session = generation;
    const states = folder.guildIds.map(id => ({ id, state: getState(id) }));

    const first = states[0].state;
    const notifSetting = states.every(s => s.state.message_notifications === first.message_notifications)
        ? first.message_notifications
        : undefined;
    const suppressEveryone = states.every(s => s.state.suppress_everyone === first.suppress_everyone)
        ? first.suppress_everyone
        : false;
    const suppressRoles = states.every(s => s.state.suppress_roles === first.suppress_roles)
        ? first.suppress_roles
        : false;

    const group: Equicord.ContextMenuRow[] = [];
    for (const { id, label, muted } of muteActions) {
        const row = muteRow(folder, muted);
        if (row) group.push({ id, label, ...row });
    }

    const changeNotif = (target: UserNotificationSetting) => {
        const targets = states.filter(s => s.state.message_notifications !== target).map(s => s.id);
        void patchGuilds(session, targets, { message_notifications: target }, folder.name);
    };

    const toggleSuppression = (kind: "everyone" | "role") => {
        const current = kind === "everyone" ? suppressEveryone : suppressRoles;
        const targets = states
            .filter(s => (kind === "everyone" ? s.state.suppress_everyone : s.state.suppress_roles) === current)
            .map(s => s.id);
        const body = kind === "everyone"
            ? { suppress_everyone: !current }
            : { suppress_roles: !current };
        void patchGuilds(session, targets, body, folder.name);
    };

    group.push({
        id: "vc-folderNotifications-notificationSettings",
        label: `Folder Notifications (${notifSetting === undefined ? "Mixed" : NOTIFICATION_LABELS[notifSetting] ?? "Mixed"})`,
        children: [
            {
                id: "vc-folderNotifications-allMessages",
                label: NOTIFICATION_LABELS[UserNotificationSetting.ALL_MESSAGES],
                radio: true,
                checked: notifSetting === UserNotificationSetting.ALL_MESSAGES,
                onClick: () => changeNotif(UserNotificationSetting.ALL_MESSAGES),
            },
            {
                id: "vc-folderNotifications-onlyMentions",
                label: NOTIFICATION_LABELS[UserNotificationSetting.ONLY_MENTIONS],
                radio: true,
                checked: notifSetting === UserNotificationSetting.ONLY_MENTIONS,
                onClick: () => changeNotif(UserNotificationSetting.ONLY_MENTIONS),
            },
            {
                id: "vc-folderNotifications-nothing",
                label: NOTIFICATION_LABELS[UserNotificationSetting.NO_MESSAGES],
                radio: true,
                checked: notifSetting === UserNotificationSetting.NO_MESSAGES,
                onClick: () => changeNotif(UserNotificationSetting.NO_MESSAGES),
            },
            { type: "separator" },
            {
                id: "vc-folderNotifications-suppressEveryone",
                label: "Suppress @everyone and @here",
                checked: suppressEveryone,
                onClick: () => toggleSuppression("everyone"),
            },
            {
                id: "vc-folderNotifications-suppressRoleMentions",
                label: "Suppress @role mentions",
                checked: suppressRoles,
                onClick: () => toggleSuppression("role"),
            },
        ],
    });

    children.push(group);
};

definePlugin({
    name: "FolderNotificationSettings",
    description: "Adds notification settings to folders for bulk changes",
    tags: ["Servers", "Utility"],
    authors: [EquicordDevs.rusk],

    contextMenus: {
        "guild-context": notificationSettingsContext,
    },

    start() {
        GuildStore.getGuildSettings().forEach(ingestEntry);
        for (const { id, label, muted } of muteActions) {
            removeItems.push(addContextMenuItem("folder-context", {
                id,
                label,
                render: ({ folderId }) => folderId ? muteRow(findFolder({ folderId }), muted) : null,
            }));
        }
    },

    gateway: {
        READY(data: Record<string, any>) {
            generation++;
            guildSettings.clear();
            const settings = data?.user_guild_settings;
            const entries = Array.isArray(settings) ? settings : settings?.entries;
            if (Array.isArray(entries)) {
                for (const entry of entries) ingestEntry(entry);
            }
        },
        USER_GUILD_SETTINGS_UPDATE(data: Record<string, any>) {
            ingestEntry(data);
        },
    },

    stop() {
        generation++;
        for (const remove of removeItems.splice(0)) remove();
        guildSettings.clear();
    },
});
