import * as DataStore from "@api/DataStore";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, RelationshipStore, UserStore } from "@api/Stores";
import { openChannel, showToast } from "@utils/native";

export const STORE_KEY = "vc-friendtags-tags";

export async function loadTags(): Promise<Record<string, string[]>> {
    const tags: Record<string, string[]> = {};
    const saved = await DataStore.get<string>(STORE_KEY);
    if (typeof saved !== "string") return tags;
    try {
        const parsed = JSON.parse(saved);
        if (!Array.isArray(parsed)) return tags;
        for (const entry of parsed) {
            if (typeof entry?.tagName !== "string" || !Array.isArray(entry.userIds)) continue;
            const name = normalizeTag(entry.tagName);
            if (name) tags[name] = entry.userIds.filter((id: unknown) => typeof id === "string" && /^\d+$/.test(id));
        }
    } catch {}
    return tags;
}

export function normalizeTag(raw: string): string {
    const tag = raw.trim().replace(/^&/, "").replace(/\s+/g, " ").trim().toLowerCase();
    if (!tag || tag.length > 32 || tag.includes("&") || tag.includes(":")) return "";
    if (Object.hasOwn(Object.prototype, tag) || tag === "__proto__" || tag === "constructor" || tag === "prototype") return "";
    return tag;
}

export function dmRecipientId(channel: Record<string, any>): string | undefined {
    if (channel.type !== 1) return;
    const recipient = channel.recipients?.[0];
    return typeof recipient === "string" ? recipient : recipient?.id ?? channel.recipient_ids?.[0];
}

export function queryTaggedUsers(tagsMap: Record<string, string[]>, query: string): { userId: string; label: string; tags: string[]; }[] {
    const requested = query.split("&").slice(1).map(tag => tag.trim().toLowerCase()).filter(Boolean);
    const matchingTags = Object.entries(tagsMap).filter(([tag, ids]) => ids.length && requested.includes(tag.toLowerCase()));
    if (!matchingTags.length) return [];
    const eligible = new Set(RelationshipStore.getFriends().map(friend => String(friend.id ?? friend.user?.id)));
    for (const channel of ChannelStore.getChannels()) {
        const id = dmRecipientId(channel);
        if (id) eligible.add(id);
    }
    const byUser = new Map<string, string[]>();
    for (const [tag, ids] of matchingTags) {
        for (const uid of ids) {
            if (!eligible.has(uid)) continue;
            const list = byUser.get(uid) ?? [];
            list.push(tag);
            byUser.set(uid, list);
        }
    }
    return [...byUser.entries()]
        .map(([userId, tags]) => {
            const u = UserStore.getUser(userId);
            return { userId, label: String(u?.global_name || u?.username || userId), tags };
        })
        .sort((a, b) => a.label.localeCompare(b.label));
}

export async function openDmForUser(userId: string): Promise<void> {
    const existing = ChannelStore.getChannels().find(channel => dmRecipientId(channel) === userId);
    if (existing?.id) {
        openChannel?.(String(existing.id), null);
        return;
    }
    try {
        const res = await RestAPI.post<{ id?: string; }>({
            url: "/users/@me/channels",
            body: { recipient_id: userId },
        });
        if (res.body?.id) openChannel?.(String(res.body.id), null);
        else showToast?.("Could not open DM channel.", "warning");
    } catch {
        showToast?.("Could not open DM channel.", "danger");
    }
}
