import { ChannelStore, GuildStore } from "@api/Stores";

export type LoggedAttachment = {
    filename: string;
    url?: string;
    contentType?: string;
    size?: number;
};

export type LoggedEntry = {
    id: string;
    channelId: string;
    guildId?: string;
    channelName?: string;
    guildName?: string;
    authorId?: string;
    avatar?: string | null;
    silent?: boolean;
    displayName?: string | null;
    replyTo?: string;
    imported?: boolean;
    author: string;
    content: string;
    before?: string;
    after?: string;
    timestamp?: number;
    kind: "deleted" | "edited";
    ghostPing?: boolean;
    attachments?: LoggedAttachment[];
    hasEmbeds?: boolean;
    hasEmbedImage?: boolean;
    hasEmbedVideo?: boolean;
    at: number;
};

const VALID_QUERY_KEYS = new Set([
    "server", "guild", "channel", "in", "user", "from", "message", "has",
    "before", "after", "around", "near", "during", "status",
]);
const LINK_RE = /[-a-zA-Z0-9@:%._+~#=]{1,256}\.[a-zA-Z0-9()]{1,6}\b([-a-zA-Z0-9()@:%_+.~#?&//=]*)/;

function matchesQueryToken(key: string, value: string, entry: LoggedEntry): boolean {
    const lowerVal = value.toLowerCase();
    switch (key) {
        case "in":
        case "channel": {
            const ch = entry.channelId ? ChannelStore.getChannel(entry.channelId) : undefined;
            return entry.channelId === value || Boolean((ch?.name ?? entry.channelName)?.toLowerCase().includes(lowerVal));
        }
        case "message":
            return entry.id === value;
        case "from":
        case "user":
            return entry.authorId === value || entry.author.toLowerCase().includes(lowerVal);
        case "guild":
        case "server": {
            const guildId = entry.guildId ?? (entry.channelId ? ChannelStore.getChannel(entry.channelId)?.guild_id : undefined);
            if (!guildId) return false;
            const guild = GuildStore.getGuild(guildId);
            return guildId === value || Boolean((guild?.name ?? entry.guildName)?.toLowerCase().includes(lowerVal));
        }
        case "status":
            if (lowerVal === "ghost" || lowerVal === "ghostping") return Boolean(entry.ghostPing);
            return entry.kind === lowerVal;
        case "before": {
            const ts = Date.parse(value);
            return Number.isFinite(ts) && entry.at < ts;
        }
        case "after": {
            const ts = Date.parse(value);
            return Number.isFinite(ts) && entry.at > ts;
        }
        case "around":
        case "near": {
            const ts = Date.parse(value);
            return Number.isFinite(ts) && Math.abs(entry.at - ts) < 86_400_000;
        }
        case "during": {
            const start = new Date(/^\d{4}-\d{2}-\d{2}$/.test(value) ? value + "T00:00:00" : value);
            const end = new Date(start.getTime());
            end.setDate(end.getDate() + 1);
            return entry.at >= start.getTime() && entry.at < end.getTime();
        }
        case "has": {
            const atts = entry.attachments ?? [];
            switch (lowerVal) {
                case "attachment": return atts.length > 0;
                case "image": return entry.hasEmbedImage || atts.some(a => a.contentType?.startsWith("image/") || /\.(png|jpe?g|gif|webp|avif)$/i.test(a.filename));
                case "video": return entry.hasEmbedVideo || atts.some(a => a.contentType?.startsWith("video/") || /\.(mp4|webm|mov|m4v)$/i.test(a.filename));
                case "embed": return Boolean(entry.hasEmbeds);
                case "link": return LINK_RE.test(entry.content);
                default: return false;
            }
        }
        default:
            return false;
    }
}

export function filterLogsByQuery(logs: LoggedEntry[], rawQuery: string): LoggedEntry[] {
    const trimmed = rawQuery.trim();
    if (!trimmed) return logs;
    const queries: { key: string; value: string; negate: boolean }[] = [];
    const freeTerms: string[] = [];

    for (const part of trimmed.split(/\s+/)) {
        if (!part) continue;
        const negate = part.startsWith("!") || part.startsWith("-");
        const clean = negate ? part.slice(1) : part;
        const colon = clean.indexOf(":");
        if (colon > 0 && colon < clean.length - 1) {
            const key = clean.slice(0, colon).toLowerCase();
            const value = clean.slice(colon + 1);
            if (VALID_QUERY_KEYS.has(key)) {
                queries.push({ key, value, negate });
                continue;
            }
        }
        freeTerms.push(part.toLowerCase());
    }

    const freeText = freeTerms.join(" ");
    return logs.filter(entry => {
        for (const q of queries) {
            const matched = matchesQueryToken(q.key, q.value, entry);
            if (q.negate ? matched : !matched) return false;
        }
        if (freeText && !entry.content.toLowerCase().includes(freeText) && !entry.author.toLowerCase().includes(freeText)) {
            return false;
        }
        return true;
    });
}

export function logKey(e: LoggedEntry) {
    return JSON.stringify([e.id, e.kind, e.at, e.content]);
}
