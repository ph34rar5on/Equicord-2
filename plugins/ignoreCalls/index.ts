import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { dispatchGatewayEvent } from "@api/Gateway";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    permanentlyIgnoredUsers: {
        type: OptionType.STRING,
        description: "User or channel IDs to ignore, separated by commas",
        default: "",
    },
});

type Call = { channel_id: string; message_id?: string; region?: string; ringing?: string[]; ongoing_rings?: string[]; };
const rings = new Map<string, { call: Call; update: Call; dismissed: boolean; }>();
const temporary = new Set<string>();
let self: string | undefined;

function permanent(): Set<string> {
    return new Set(settings.store.permanentlyIgnoredUsers.split(",").map(id => id.trim()).filter(Boolean));
}

function dmRecipients(channel: Record<string, any> | undefined): string[] {
    if (channel?.type !== 1) return [];
    const ids: string[] = [];
    for (const users of [channel.recipient_ids, channel.recipients]) {
        if (!Array.isArray(users)) continue;
        for (const user of users) {
            const id = typeof user === "string" ? user : user?.id;
            if (id && id !== self) ids.push(String(id));
        }
    }
    return ids;
}

function isChannelIgnored(channelId: string): boolean {
    const perm = permanent();
    if (temporary.has(channelId) || perm.has(channelId)) return true;
    return dmRecipients(ChannelStore.getChannel(channelId)).some(id => temporary.has(id) || perm.has(id));
}

function intercept(data: Call, create: boolean) {
    const selfId = self || (UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()?.id) : undefined);
    const id = data?.channel_id ? String(data.channel_id) : "";
    if (!selfId || !id) return;

    const previous = create ? undefined : rings.get(id);
    const sameCall = previous && (!data.message_id || previous.call.message_id === data.message_id);
    const call = sameCall ? {
        message_id: previous.call.message_id,
        region: previous.call.region,
        ringing: previous.call.ringing,
        ongoing_rings: previous.call.ongoing_rings,
        ...data,
    } : data;
    const inRinging = Array.isArray(call.ringing) && call.ringing.includes(selfId);
    const inOngoing = Array.isArray(call.ongoing_rings) && call.ongoing_rings.includes(selfId);
    if (!inRinging && !inOngoing) {
        rings.delete(id);
        return;
    }

    const update = {
        ...call,
        ...(Array.isArray(call.ringing) ? { ringing: call.ringing.filter(uid => uid !== selfId) } : {}),
        ...(Array.isArray(call.ongoing_rings) ? { ongoing_rings: call.ongoing_rings.filter(uid => uid !== selfId) } : {}),
    };
    const dismissed = !!(sameCall && previous.dismissed) || isChannelIgnored(id);
    rings.set(id, { call, update, dismissed });
    if (dismissed) return update;
}

function dismiss(id: string, messageId: string | undefined) {
    const current = rings.get(id);
    if (!current || current.dismissed || current.update.message_id !== messageId) return;
    dispatchGatewayEvent("CALL_UPDATE", current.update);
    current.dismissed = true;
}

function dmChannelOrUser(event: Pick<Equicord.UiClickEvent, "target" | "channelId" | "userId">, navId?: "user-context" | "gdm-context"): string | undefined {
    const isUserContext = navId === "user-context" || event.target === "user-context";
    if (isUserContext) {
        if (!event.userId) return undefined;
        if (event.channelId) {
            const channel = ChannelStore.getChannel(event.channelId);
            if (dmRecipients(channel).includes(event.userId)) return event.channelId;
        }
        const direct = ChannelStore.getChannels().find(channel => dmRecipients(channel).includes(event.userId!));
        if (direct?.id) return String(direct.id);
        return String(event.userId);
    }
    if (event.channelId) {
        const channel = ChannelStore.getChannel(event.channelId);
        if (channel?.type === 1 || channel?.type === 3) return event.channelId;
    }
    if (event.userId) {
        const direct = ChannelStore.getChannels().find(channel => dmRecipients(channel).includes(event.userId!));
        if (direct?.id) return String(direct.id);
        return String(event.userId);
    }
    return undefined;
}

const ContextMenuPatch: NavContextMenuPatchCallback = (children, context) => {
    const id = dmChannelOrUser(context, context.navId as "user-context" | "gdm-context");
    if (!id) return;
    const ring = rings.get(id);
    const targets = [id, ...dmRecipients(ChannelStore.getChannel(id))];
    const saved = permanent();
    if (ring && !ring.dismissed && !isChannelIgnored(id)) {
        children.push([{
            id: "vc-ignore-current-call",
            label: "Ignore This Call",
            onClick() {
                dismiss(id, ring.update.message_id);
            },
        }]);
    }
    children.push([
        {
            id: "vc-ignore-calls-temp",
            label: "Temporarily Ignore Calls",
            checked: targets.some(target => temporary.has(target)),
            onClick() {
                if (targets.some(target => temporary.has(target))) {
                    for (const target of targets) temporary.delete(target);
                    return;
                }
                temporary.add(id);
                if (ring) dismiss(id, ring.update.message_id);
            },
        },
        {
            id: "vc-ignore-calls-perm",
            label: "Permanently Ignore Calls",
            checked: targets.some(target => saved.has(target)),
            onClick() {
                const list = permanent();
                if (targets.some(target => list.has(target))) {
                    for (const target of targets) list.delete(target);
                } else list.add(id);
                settings.store.permanentlyIgnoredUsers = [...list].join(", ");
                if (list.has(id) && ring) dismiss(id, ring.update.message_id);
            },
        },
    ]);
};

definePlugin({
    name: "IgnoreCalls",
    description: "Allows you to ignore calls from specific users or dm groups.",
    authors: [EquicordDevs.TheArmagan, Devs.thororen],
    tags: ["Voice"],
    settings,

    contextMenus: {
        "user-context": ContextMenuPatch,
        "gdm-context": ContextMenuPatch,
    },

    start() {
        const me = UserStore.getCurrentUser();
        if (me?.id) self = String(me.id);
    },

    stop() {
        temporary.clear();
        rings.clear();
        self = undefined;
    },

    gateway: {
        READY(data: { user?: { id?: string; }; }) {
            rings.clear();
            if (data?.user?.id) self = String(data.user.id);
        },
        CALL_DELETE({ channel_id }) {
            rings.delete(channel_id);
        },
    },

    gatewayBefore: {
        CALL_CREATE: (call: Call) => intercept(call, true),
        CALL_UPDATE: (call: Call) => intercept(call, false),
    },
});
