import { addMessageAccessory, removeMessageAccessory } from "@api/MessageAccessories";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, PermissionStore, UserStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { avatarUrlFor } from "@utils/mentionAccessory";
import { openModal } from "@utils/modal";
import { openChannel, openUserProfile } from "@utils/native";
import definePlugin from "@utils/types";

const INVITE_RE = /https?:\/\/(?:(?:www\.)?discord\.gg|(?:(?:www|ptb|canary)\.)?discord(?:app)?\.com\/invite)\/([a-zA-Z0-9-]{2,32})/gi;
const MAX_CACHE = 500;

interface InviteInfo {
    guildId?: string;
    guildName: string;
    discoverable: boolean;
    icon?: string;
    description?: string;
    members?: number;
    online?: number;
    channel?: string;
    inviterId?: string;
    inviterName?: string;
    inviterAvatar?: string;
    expiresAt?: string;
}

const inviteCache = new Map<string, InviteInfo | null>();
const inFlight = new Map<string, Promise<InviteInfo | null>>();

function parseInviteBody(d: any): InviteInfo | null {
    if (!d || typeof d.code !== "string") return null;
    return {
        guildId: typeof d.guild?.id === "string" ? d.guild.id : undefined,
        guildName: typeof d.guild?.name === "string" ? d.guild.name : "Unknown Server",
        discoverable: Array.isArray(d.guild?.features) && d.guild.features.includes("DISCOVERABLE"),
        icon: typeof d.guild?.icon === "string" ? d.guild.icon : undefined,
        description: typeof d.guild?.description === "string" ? d.guild.description : undefined,
        members: typeof d.approximate_member_count === "number" ? d.approximate_member_count : undefined,
        online: typeof d.approximate_presence_count === "number" ? d.approximate_presence_count : undefined,
        channel: typeof d.channel?.name === "string" ? d.channel.name : undefined,
        inviterId: typeof d.inviter?.id === "string" ? d.inviter.id : undefined,
        inviterName: d.inviter ? String(d.inviter.global_name || d.inviter.username || "") || undefined : undefined,
        inviterAvatar: typeof d.inviter?.id !== "string" ? undefined : d.inviter.avatar
            ? `https://cdn.discordapp.com/avatars/${d.inviter.id}/${d.inviter.avatar}.webp?size=80`
            : avatarUrlFor(d.inviter.id, d.inviter).url,
        expiresAt: typeof d.expires_at === "string" ? d.expires_at : undefined,
    };
}

function fetchInvite(code: string): Promise<InviteInfo | null> {
    const existing = inFlight.get(code);
    if (existing) return existing;

    const promise = RestAPI.get<any>({
        url: `/invites/${encodeURIComponent(code)}`,
        query: { with_counts: true, with_expiration: true },
    })
        .then(res => {
            const info = parseInviteBody(res.body);
            if (inviteCache.size >= MAX_CACHE) {
                const oldest = inviteCache.keys().next().value;
                if (oldest !== undefined) inviteCache.delete(oldest);
            }
            inviteCache.set(code, info);
            return info;
        })
        .catch(() => {
            inviteCache.set(code, null);
            return null;
        })
        .finally(() => {
            inFlight.delete(code);
        });

    inFlight.set(code, promise);
    return promise;
}

function extractCodes(content: string): string[] {
    if (!/discord\.gg\/|\/invite\//i.test(content)) return [];
    INVITE_RE.lastIndex = 0;
    const codes: string[] = [];
    const seen = new Set<string>();
    let m: RegExpExecArray | null;
    while ((m = INVITE_RE.exec(content)) !== null) {
        const code = m[1];
        if (!seen.has(code)) {
            seen.add(code);
            codes.push(code);
        }
    }
    return codes;
}

definePlugin({
    name: "BetterInvites",
    description: "See invites expiration date, view inviter profile and preview servers before joining by clicking the name",
    authors: [Devs.iamme, Devs.thororen],
    tags: ["Appearance", "Customisation", "Chat", "Servers"],

    start() {
        addMessageAccessory("BetterInvites", async ({ message }) => {
            const codes = extractCodes(String(message.content ?? ""));
            if (!codes.length) return null;
            const invites = await Promise.all(codes.map(code => inviteCache.has(code) ? inviteCache.get(code) : fetchInvite(code)));
            const nodes: Equicord.UiNode[] = [];
            for (const [i, info] of invites.entries()) {
                if (!info) continue;
                if (info.inviterId) {
                    const isSelf = UserStore.getCurrentUser()?.id === info.inviterId;
                    const text = isSelf ? `You sent an invite to join ${info.guildName}` : `${info.inviterName || "Someone"} invited you to ${info.guildName}`;
                    nodes.push({
                        type: "row",
                        gap: 4,
                        align: "center",
                        children: [
                            {
                                type: "row", action: openUserProfile ? info.inviterId : undefined,
                                children: [{ type: "avatar", userId: info.inviterId, name: info.inviterName, src: info.inviterAvatar, size: 18 }],
                            },
                            { type: "text", text, size: 14 },
                        ],
                    });
                }
                if (info.expiresAt) {
                    const expires = Math.round(Date.parse(info.expiresAt) / 1000);
                    if (Number.isFinite(expires)) {
                        nodes.push({
                            type: "icon", icon: "icons/CircleInformation.svg", color: "muted", size: 18,
                            tooltip: `This invite will expire <t:${expires}:R>`,
                        });
                    }
                }
                if (info.guildId || info.description || info.channel || info.members !== undefined) nodes.push({
                    type: "button", id: "preview-" + i, label: "Preview " + info.guildName,
                    action: "preview:" + codes[i], size: "small", variant: "secondary",
                });
            }
            return nodes.length ? nodes : null;
        }, undefined, async ({ action }) => {
            if (!action) return;
            if (!action.startsWith("preview:")) {
                openUserProfile?.(action);
                return;
            }
            const code = action.slice(8);
            const info = inviteCache.get(code);
            if (!info) return;
            if (info.discoverable && info.guildId && /^\d{1,20}$/.test(info.guildId)) {
                const preview = await RestAPI.get<Record<string, any>>({ url: `/guilds/${info.guildId}/preview` })
                    .then(response => response.body).catch(() => null);
                if (inviteCache.get(code) !== info) return;
                if (preview?.id === info.guildId) {
                    info.description = preview.description ?? info.description;
                    info.icon = preview.icon ?? info.icon;
                    info.members = preview.approximate_member_count ?? info.members;
                    info.online = preview.approximate_presence_count ?? info.online;
                }
            }
            const children: Equicord.UiNode[] = [];
            if (info.guildId && info.icon) children.push({
                type: "image", size: 64, radius: 16,
                src: `https://cdn.discordapp.com/icons/${info.guildId}/${info.icon}.webp?size=128`,
            });
            if (info.description) children.push({ type: "text", text: info.description });
            if (info.members !== undefined) {
                const online = info.online === undefined ? "" : ` · ${info.online} online`;
                children.push({ type: "text", text: `${info.members} members${online}`, color: "muted" });
            }
            if (info.channel) children.push({ type: "text", text: "#" + info.channel });
            const channels = info.guildId ? ChannelStore.getChannels(info.guildId)
                .filter(c => c.guild_id === info.guildId && [0, 5, 15, 16].includes(c.type) && c.name && PermissionStore.can(PermissionsBits.VIEW_CHANNEL, c))
                .sort((a, b) => a.position - b.position) : [];
            if (channels.length) children.push({
                type: "scroll", id: "invite-channels", gap: 4, maxHeight: 280,
                children: channels.map((c): Equicord.UiNode => ({
                    type: "button", id: c.id, action: c.id, label: "#" + c.name, size: "small", variant: "secondary",
                })),
            });
            const modal = openModal({
                title: info.guildName, body: { type: "stack", gap: 6, children },
                onAction(id) {
                    if (!channels.some(c => c.id === id)) return;
                    modal.close();
                    openChannel?.(id, info.guildId);
                },
            });
        });
    },

    stop() {
        removeMessageAccessory("BetterInvites");
        inviteCache.clear();
        inFlight.clear();
    },
});
