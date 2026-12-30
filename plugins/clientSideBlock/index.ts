import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, RelationshipStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { historyFilter } from "@utils/historyFilter";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    hideVc: {
        type: OptionType.BOOLEAN,
        description: "Hide voice channels containing blocked users.",
        default: false,
        restartNeeded: true,
    },
    usersToBlock: {
        type: OptionType.STRING,
        description: "User IDs seperated by a comma and a space",
        restartNeeded: true,
        default: "",
    },
    hideBlockedUsers: {
        type: OptionType.BOOLEAN,
        description: "Should blocked users should also be hidden everywhere",
        default: true,
        restartNeeded: true,
    },
    hideBlockedMessages: {
        type: OptionType.BOOLEAN,
        description: "Should messages from blocked users should be hidden fully (same as the old noblockedmessages plugin)",
        default: true,
        restartNeeded: true,
    },
    hideEmptyRoles: {
        type: OptionType.BOOLEAN,
        description: "Should role headers be hidden if all of their members are blocked",
        restartNeeded: true,
        default: true,
    },
    blockedReplyDisplay: {
        type: OptionType.SELECT,
        description: "What should display instead of the message when someone replies to someone you have hidden",
        restartNeeded: true,
        options: [
            { value: "displayText", label: "Display text saying a hidden message was replied to", default: true },
            { value: "hideReply", label: "Literally nothing" },
        ],
    },
    guildBlackList: {
        type: OptionType.STRING,
        description: "Guild ids to disable functionality in",
        restartNeeded: true,
        default: "",
    },
    guildWhiteList: {
        type: OptionType.STRING,
        description: "Guild ids to enable functionality in",
        restartNeeded: true,
        default: "",
    },
});

const discordBlocked = new Set<string>();

function parseIds(raw: string): string[] {
    return String(raw ?? "").split(/[,\s]+/).map(s => s.trim()).filter(Boolean);
}

function hydrateBlocked(): void {
    discordBlocked.clear();
    for (const rel of RelationshipStore.getBlocked()) {
        const id = rel?.id ?? rel?.user_id ?? rel?.user?.id;
        if (typeof id === "string") discordBlocked.add(id);
    }
}

function isGuildDisabled(guildId?: string): boolean {
    if (!guildId) return false;
    const bl = parseIds(settings.store.guildBlackList);
    if (bl.includes(guildId)) return true;
    const wl = parseIds(settings.store.guildWhiteList);
    if (wl.length > 0 && !wl.includes(guildId)) return true;
    return false;
}

function isExplicitlyBlocked(userId?: string): boolean {
    if (!userId) return false;
    return parseIds(settings.store.usersToBlock).includes(userId);
}

function isDiscordBlocked(userId?: string): boolean {
    if (!userId) return false;
    return discordBlocked.has(userId) || RelationshipStore.getRelationship(userId)?.type === 2;
}

function isLocallyBlocked(userId?: string, guildId?: string): boolean {
    if (!userId || isGuildDisabled(guildId)) return false;
    if (settings.store.hideBlockedUsers && isDiscordBlocked(userId)) {
        return true;
    }
    return isExplicitlyBlocked(userId);
}

function blockedDm(channel: Record<string, any>): boolean {
    if (channel?.type !== 1) return false;
    const recipients = channel.recipient_ids ?? channel.recipients;
    if (!Array.isArray(recipients) || recipients.length !== 1) return false;
    const user = recipients[0];
    return isLocallyBlocked(typeof user === "string" ? user : user?.id);
}

function shouldHideMessageFrom(userId?: string, guildId?: string): boolean {
    if (!userId || isGuildDisabled(guildId)) return false;
    if (isExplicitlyBlocked(userId)) return true;
    if (settings.store.hideBlockedMessages && settings.store.hideBlockedUsers && isDiscordBlocked(userId)) {
        return true;
    }
    return false;
}

function resolveGuildId(data: Record<string, any> | undefined): string | undefined {
    if (typeof data?.guild_id === "string") return data.guild_id;
    if (typeof data?.channel_id === "string") {
        const ch = ChannelStore.getChannel(data.channel_id);
        if (typeof ch?.guild_id === "string") return ch.guild_id;
    }
    return undefined;
}

function filterUsers(container: any, key: string | number, guildId?: string): boolean {
    const rows = container?.[key];
    if (!Array.isArray(rows)) return false;
    const visible = rows.filter(row => !isLocallyBlocked(row?.user?.id ?? row?.user_id, guildId));
    if (visible.length === rows.length) return false;
    container[key] = visible;
    return true;
}

function filterGuildPayload(g: Record<string, any>): boolean {
    if (!g || typeof g !== "object") return false;
    const guildId = g.guild_id ?? g.id;
    if (isGuildDisabled(guildId)) return false;

    let changed = filterUsers(g, "members", guildId);
    if (filterUsers(g, "presences", guildId)) changed = true;

    if (settings.store.hideVc && Array.isArray(g.voice_states)) {
        const blockedVcIds = new Set<string>();
        const filteredVs = g.voice_states.filter((vs: any) => {
            if (isLocallyBlocked(vs?.user_id, guildId)) {
                if (typeof vs?.channel_id === "string") blockedVcIds.add(vs.channel_id);
                return false;
            }
            return true;
        });
        if (filteredVs.length !== g.voice_states.length) {
            g.voice_states = filteredVs;
            changed = true;
        }
        if (blockedVcIds.size > 0 && Array.isArray(g.channels)) {
            const filteredCh = g.channels.filter((ch: any) => !(ch && (ch.type === 2 || ch.type === 13) && blockedVcIds.has(ch.id)));
            if (filteredCh.length !== g.channels.length) {
                g.channels = filteredCh;
                changed = true;
            }
        }
    }

    return changed;
}

function filterReady(data: Record<string, any>): boolean {
    let changed = filterUsers(data, "presences");
    if (filterUsers(data.merged_presences, "friends")) changed = true;
    for (const key of ["private_channels", "lazy_private_channels"]) {
        if (!Array.isArray(data[key])) continue;
        const visible = data[key].filter((ch: any) => !blockedDm(ch));
        if (visible.length === data[key].length) continue;
        data[key] = visible;
        changed = true;
    }
    if (Array.isArray(data.guilds)) {
        for (const [index, guild] of data.guilds.entries()) {
            if (!guild?.id || isGuildDisabled(guild.id)) continue;
            if (filterGuildPayload(guild)) changed = true;
            if (filterUsers(data.merged_members, index, guild.id)) changed = true;
            if (filterUsers(data.merged_presences?.guilds, index, guild.id)) changed = true;
        }
    }
    return changed;
}

function filterMemberListItems(items: any[], guildId?: string): { items: any[]; changed: boolean; } {
    let changed = false;
    const kept: any[] = [];
    for (const item of items) {
        const memberUid = item?.member?.user?.id ?? item?.member?.user_id;
        if (memberUid && isLocallyBlocked(String(memberUid), guildId)) {
            changed = true;
            continue;
        }
        kept.push(item);
    }

    if (!settings.store.hideEmptyRoles || !changed) {
        return { items: kept, changed };
    }

    // Drop role group headers that have zero remaining members beneath them
    const pruned: any[] = [];
    for (let i = 0; i < kept.length; i++) {
        const cur = kept[i];
        if (cur?.group) {
            const next = kept[i + 1];
            if (!next || next.group) {
                continue;
            }
        }
        pruned.push(cur);
    }
    return { items: pruned, changed: true };
}

const hiddenText = "↓ Replying to blocked message";

function referencedMessage(message: Record<string, any>) {
    if (message.referenced_message !== undefined) return message.referenced_message;
    const ref = message.message_reference;
    if (message.type !== 19 || ref?.type === 1 || typeof ref?.message_id !== "string") return;
    const channelId = ref.channel_id ?? message.channel_id;
    if (typeof channelId === "string") return MessageStore.getMessage(channelId, ref.message_id);
}

function hiddenReply({ id, channel_id, guild_id, author, timestamp }: Record<string, any>) {
    return { id, channel_id, guild_id, author, timestamp, type: 0, content: hiddenText, attachments: [], embeds: [] };
}

function handleMessageEvent(msg: Record<string, any>) {
    if (!msg) return;
    const guildId = resolveGuildId(msg);
    if (shouldHideMessageFrom(msg?.author?.id, guildId)) {
        return false;
    }
    const reply = referencedMessage(msg);
    if (reply && isLocallyBlocked(reply.author?.id, guildId)) {
        if (settings.store.blockedReplyDisplay === "hideReply") {
            delete msg.referenced_message;
            delete msg.message_reference;
        } else {
            msg.referenced_message = hiddenReply(reply);
        }
        return msg;
    }
}

const history = historyFilter("__equicordLocalHidden", message =>
    shouldHideMessageFrom(message.author?.id, resolveGuildId(message)));

function updateRelationship(r: { id?: string; type?: number }) {
    if (typeof r?.id !== "string") return;
    if (r.type === 2) discordBlocked.add(r.id);
    else discordBlocked.delete(r.id);
    history.refresh();
}

definePlugin({
    name: "ClientSideBlock",
    description: "Allows you to locally hide almost all content from any user",
    authors: [Devs.Samwich, EquicordDevs.KamiRu],
    tags: ["Utility"],
    settings,

    start() {
        hydrateBlocked();
        history.start();
    },

    stop() {
        history.stop();
        discordBlocked.clear();
    },

    gateway: {
        ...history.events,
        READY(data: { relationships?: { id?: string; type?: number; }[]; }) {
            history.clear();
            discordBlocked.clear();
            if (Array.isArray(data?.relationships)) {
                for (const r of data.relationships) {
                    if (r?.type === 2 && typeof r.id === "string") discordBlocked.add(r.id);
                }
            }
            history.scan();
        },
        RELATIONSHIP_ADD: updateRelationship,
        RELATIONSHIP_UPDATE: updateRelationship,
        RELATIONSHIP_REMOVE(r: { id?: string }) {
            updateRelationship({ id: r?.id });
        },
    },

    renderMessageAccessory({ message, channelId, messageId }) {
        const guildId = resolveGuildId(message);
        if (shouldHideMessageFrom(message.author?.id, guildId)) return { type: "hide_message" };
        const reply = referencedMessage(message);
        if (!reply || !isLocallyBlocked(reply.author?.id, guildId)) return;
        if (settings.store.blockedReplyDisplay === "hideReply") {
            updateMessage(channelId, messageId, { referenced_message: null, message_reference: null });
        } else if (reply.content !== hiddenText || reply.attachments?.length || reply.embeds?.length
            || reply.sticker_items?.length || reply.message_snapshots?.length || reply.poll || reply.components?.length) {
            updateMessage(channelId, messageId, { referenced_message: hiddenReply(reply) });
        }
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!data) return;
            let changed = false;
            if (Array.isArray(data.relationships)) {
                discordBlocked.clear();
                for (const r of data.relationships) {
                    if (r?.type === 2 && typeof r.id === "string") discordBlocked.add(r.id);
                }
                const filteredRels = data.relationships.filter((r: any) => {
                    if (r?.type === 1 && isExplicitlyBlocked(r?.id)) return false;
                    return true;
                });
                if (filteredRels.length !== data.relationships.length) {
                    data.relationships = filteredRels;
                    changed = true;
                }
            }
            if (filterReady(data) || changed) return data;
        },
        READY_SUPPLEMENTAL(data: Record<string, any>) {
            if (data && filterReady(data)) return data;
        },
        GUILD_MEMBERS_CHUNK(data: Record<string, any>) {
            if (filterGuildPayload(data)) return data;
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (filterGuildPayload(g)) return g;
        },
        GUILD_MEMBER_LIST_UPDATE(data: Record<string, any>) {
            if (!data || !Array.isArray(data.ops)) return;
            const guildId = typeof data.guild_id === "string" ? data.guild_id : undefined;
            if (isGuildDisabled(guildId)) return;
            let changed = false;
            for (const op of data.ops) {
                if (!op || typeof op !== "object") continue;
                if (Array.isArray(op.items)) {
                    const res = filterMemberListItems(op.items, guildId);
                    if (res.changed) {
                        op.items = res.items;
                        changed = true;
                    }
                } else if (op.item?.member) {
                    const uid = op.item.member?.user?.id ?? op.item.member?.user_id;
                    if (uid && isLocallyBlocked(String(uid), guildId)) {
                        op.op = "DELETE";
                        delete op.item;
                        changed = true;
                    }
                }
            }
            if (changed) return data;
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (blockedDm(ch)) return false;
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            return handleMessageEvent(msg);
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            return handleMessageEvent(msg);
        },
        TYPING_START(data: Record<string, any>) {
            if (isLocallyBlocked(data?.user_id, resolveGuildId(data))) return false;
        },
        PRESENCE_UPDATE(data: Record<string, any>) {
            if (isLocallyBlocked(data?.user?.id ?? data?.user_id, resolveGuildId(data))) return false;
        },
        MESSAGE_REACTION_ADD(data: Record<string, any>) {
            if (isLocallyBlocked(data?.user_id, resolveGuildId(data))) return false;
        },
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            if (settings.store.hideVc && isLocallyBlocked(data?.user_id, resolveGuildId(data))) {
                return false;
            }
        },
    },
});
