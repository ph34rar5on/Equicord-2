import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, PermissionsBits } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    roleIconFileFormat: {
        type: OptionType.SELECT,
        description: "File format to use when viewing role icons",
        options: [
            { label: "png", value: "png", default: true },
            { label: "webp", value: "webp" },
            { label: "jpg", value: "jpg" },
        ],
    },
});

const cleanups: (() => void)[] = [];

interface RoleTarget {
    guild: Record<string, any>;
    guildId: string;
    role: Record<string, any>;
}

function roleTarget({ roleId, guildId, channelId }: Equicord.ContextMenuContext): RoleTarget | undefined {
    if (!roleId) return;
    guildId ||= channelId && ChannelStore.getChannel(channelId)?.guild_id;
    const guild = guildId && GuildStore.getGuild(guildId);
    const role = guild && Array.isArray(guild.roles) && guild.roles.find((r: any) => String(r.id) === roleId);
    if (guildId && guild && role) return { guild, guildId, role };
}

function formatRoleColor(role: Record<string, any>): string | null {
    const num = Number(role?.color || role?.colors?.primary_color || 0);
    if (!Number.isFinite(num) || num <= 0) return null;
    return `#${(num & 0xffffff).toString(16).padStart(6, "0")}`;
}

definePlugin({
    name: "BetterRoleContext",
    description: "Adds options to copy role color / edit role / view role icon when right clicking roles in the user profile or in the member list",
    tags: ["Roles", "Appearance"],
    authors: [Devs.Ven, Devs.goodbee, Devs.nightmaresan],
    isVencord: true,
    settings,

    start() {
        cleanups.push(
            addContextMenuItem("dev-context", {
                icon: "icons/Pencil.svg",
                id: "vc-edit-role",
                label: "Edit Role",
                nativeAction: "editRole",
                before: "Copy Role ID",
                render(context) {
                    const target = roleTarget(context);
                    if (!target || !PermissionStore.can(PermissionsBits.MANAGE_ROLES, target.guild)) return null;
                    return {};
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/PaintPalette.svg",
                id: "vc-copy-role-color",
                label: "Copy Role Color",
                before: "Copy Role ID",
                render(context) {
                    const target = roleTarget(context);
                    if (!target) return null;
                    const { role } = target;
                    const hex = formatRoleColor(role);
                    if (!hex) return null;
                    return {
                        onClick() {
                            copyToClipboard?.(hex);
                        },
                    };
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/Image.svg",
                id: "vc-view-role-icon",
                label: "View Role Icon",
                render(context) {
                    const target = roleTarget(context);
                    if (!target?.role.icon) return null;
                    return {
                        onClick() {
                            const { role } = target;
                            const url = `https://cdn.discordapp.com/role-icons/${role.id}/${role.icon}.${settings.store.roleIconFileFormat}`;
                            openModal({
                                body: { type: "image", src: url.replace("cdn.discordapp.com", "media.discordapp.net"), width: 128, height: 128 },
                                footer: [{ label: "Open in Browser", variant: "secondary", action: "open" }],
                                onAction: action => action === "open" && openExternal?.(url),
                            });
                        },
                    };
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/User.svg",
                id: "vc-view-role-members",
                label: "View Role Members",
                render(context) {
                    const target = roleTarget(context);
                    if (!target) return null;
                    return {
                        async onClick() {
                            const members: Record<string, any>[] = Array.isArray(target.guild.members) ? target.guild.members : [];
                            const names = new Map<string, string>();
                            let ids = new Set<string>();
                            for (const m of members) {
                                const uid = String(m?.user?.id ?? m?.user_id ?? "");
                                if (!uid) continue;
                                const label = m.nick || m.user?.global_name || m.user?.username;
                                if (label) names.set(uid, label);
                                if (String(target.role.id) === target.guildId || (Array.isArray(m.roles) && m.roles.map(String).includes(String(target.role.id)))) {
                                    ids.add(uid);
                                }
                            }

                            try {
                                const res = await RestAPI.get<string[]>({
                                    url: `/guilds/${target.guildId}/roles/${target.role.id}/member-ids`,
                                });
                                if (res.ok && Array.isArray(res.body) && res.body.every(id => typeof id === "string" && id)) {
                                    ids = new Set(res.body);
                                }
                            } catch {}

                            const rows = [...ids].sort((a, b) => (names.get(a) ?? a).localeCompare(names.get(b) ?? b));
                            const pageSize = 50;
                            let offset = 0;
                            function body(): Equicord.UiNode {
                                if (!rows.length) return { type: "text", text: "No members found." };
                                const children: Equicord.UiNode[] = [];
                                if (rows.length > pageSize) children.push({
                                    type: "row", align: "center", gap: 8, children: [
                                        { type: "button", id: "prev", label: "Previous", action: "prev", disabled: offset === 0 },
                                        { type: "text", text: `${offset / pageSize + 1} / ${Math.ceil(rows.length / pageSize)}` },
                                        { type: "button", id: "next", label: "Next", action: "next", disabled: offset + pageSize >= rows.length },
                                    ],
                                });
                                children.push({
                                    type: "scroll", maxHeight: 380, id: "role-members-" + offset, gap: 6,
                                    children: rows.slice(offset, offset + pageSize).map(userId => {
                                        const user = names.has(userId) ? undefined : UserStore.getUser(userId);
                                        const name = names.get(userId) || user?.global_name || user?.username || userId;
                                        return { type: "row", align: "center", gap: 8, children: [
                                            { type: "avatar", userId, name, size: 32 },
                                            { type: "user_mention", userId, name },
                                        ] };
                                    }),
                                });
                                return { type: "stack", gap: 8, children };
                            }
                            const modal = openModal({
                                title: `${target.role.name} (${rows.length})`,
                                body: body(),
                                onAction(action) {
                                    if (action === "prev" && offset > 0) offset -= pageSize;
                                    else if (action === "next" && offset + pageSize < rows.length) offset += pageSize;
                                    else return;
                                    modal.update({ body: body() });
                                },
                            });
                        },
                    };
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
