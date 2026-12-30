import { openContextMenu } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { pickFiles } from "@api/Files";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { avatarUrlFor } from "@utils/mentionAccessory";
import { openModal } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_BASE_URL = "https://decor.fieryflames.dev";
const DEFAULT_CDN_URL = "https://ugc.decor.fieryflames.dev";
const DEFAULT_CLIENT_ID = "1096966363416899624";
const INVITE_KEY = "dXp2SdxDcP";
const GUIDELINES = "https://github.com/decor-discord/.github/blob/main/GUIDELINES.md";
const AUTH_KEY = "decor-auth";
const DECORATION_FETCH_COOLDOWN = 1000 * 60 * 60 * 4; // 4 hours

interface Decoration {
    hash: string;
    animated?: boolean;
    alt?: string | null;
    authorId?: string | null;
    reviewed?: boolean | null;
    presetId?: string | null;
}

interface DecorPreset {
    id: string;
    name: string;
    description: string | null;
    decorations: Decoration[];
    authorIds?: string[];
}

const nextFetch = new Map<string, number>();
const fetchQueue = new Set<string>();
let fetchTimer: number | undefined;
let cdnUrl = DEFAULT_CDN_URL;
let clientId = DEFAULT_CLIENT_ID;
let presets: DecorPreset[] = [];
let ownDecorations: Decoration[] = [];
let ownRevision = 0;
let selectedDecoration: Decoration | null = null;
let authTokens: Record<string, string> = {};
let active = false;

function baseUrl(): string {
    return (settings.store.baseUrl || DEFAULT_BASE_URL).replace(/\/+$/, "");
}

function decorationToAsset(dec: Pick<Decoration, "hash" | "animated">): string {
    if (dec.hash.startsWith("a_")) return dec.hash;
    return `${dec.animated ? "a_" : ""}${dec.hash}`;
}

function decorateUrl(asset: string, canAnimate = true): string {
    const parts = asset.split("_");
    if (asset.startsWith("a_") && !canAnimate) parts.shift();
    return `${cdnUrl}/${encodeURIComponent(parts.join("_"))}.png`;
}

function getToken(): string {
    const meId = UserStore.getCurrentUser()?.id || "";
    return meId ? (authTokens[meId] || "") : "";
}

function findDecorationByHash(hash: string): { decoration: Decoration; preset?: DecorPreset } | null {
    const own = ownDecorations.find(d => d.hash === hash || decorationToAsset(d) === hash);
    if (own) return { decoration: own };
    for (const preset of presets) {
        const dec = (preset.decorations ?? []).find(d => d.hash === hash || decorationToAsset(d) === hash);
        if (dec) return { decoration: dec, preset };
    }
    return null;
}

async function fetchAuthApi(path: string, init?: Equicord.FetchInit): Promise<Equicord.FetchResponse> {
    const token = getToken();
    if (!token) throw new Error("Not authorized with Decor");
    const res = await fetch(`${baseUrl()}/api${path}`, {
        ...init,
        headers: {
            ...(init?.headers ?? {}),
            Authorization: `Bearer ${token}`,
        },
    });
    if (!res.ok) {
        const text = await res.text().catch(() => "");
        throw new Error(text || `HTTP ${res.status}`);
    }
    return res;
}

async function loadConfig(): Promise<void> {
    try {
        const response = await fetch(`${baseUrl()}/api/config`);
        if (!response.ok || !active) return;
        const config = await response.json<{ CDN_URL?: string; CLIENT_ID?: string }>();
        if (config.CDN_URL && /^https:\/\//i.test(config.CDN_URL)) {
            cdnUrl = config.CDN_URL.replace(/\/+$/, "");
        }
        if (config.CLIENT_ID && /^\d{16,21}$/.test(config.CLIENT_ID)) {
            clientId = config.CLIENT_ID;
        }
    } catch {
        log.error("failed to fetch decor config");
    }
}

async function fetchDecorUsers(ids: string[]): Promise<void> {
    if (!ids.length) return;
    const revision = ownRevision;
    try {
        const res = await fetch(`${baseUrl()}/api/users?ids=${encodeURIComponent(JSON.stringify(ids))}`);
        if (!res.ok || !active) return;
        const map = await res.json<Record<string, string | null>>();
        if (map && typeof map === "object") {
            const now = Date.now();
            const images: Record<string, string | null> = {};
            for (const uid of ids) {
                if (uid === UserStore.getCurrentUser()?.id && revision !== ownRevision) continue;
                nextFetch.set(uid, now + DECORATION_FETCH_COOLDOWN);
                const asset = map[uid];
                images[uid] = typeof asset === "string" && asset ? decorateUrl(asset) : null;
            }
            equicord.native.setMemberDecorations?.(images);
        }
    } catch (e) {
        log.error("Failed to fetch Decor users", e);
    }
}

async function fetchOwnDecorations(): Promise<void> {
    const meId = UserStore.getCurrentUser()?.id;
    if (!meId || !getToken() || !active) return;
    const revision = ownRevision;
    try {
        const [listRes, curRes] = await Promise.all([
            fetchAuthApi("/users/@me/decorations"),
            fetchAuthApi("/users/@me/decoration"),
        ]);
        if (!active) return;
        const list = await listRes.json<Decoration[]>();
        const current = await curRes.json<Decoration | null>();
        if (!active || revision !== ownRevision || meId !== UserStore.getCurrentUser()?.id || !getToken()) return;
        ownDecorations = Array.isArray(list) ? list : [];
        selectedDecoration = current && typeof current === "object" && current.hash ? current : null;
    } catch (e) {
        log.error("Failed to fetch Decor decorations", e);
    }
}

function queueUserFetch(userId: string, force = false): void {
    if (!userId || !active) return;
    const now = Date.now();
    if (!force && (nextFetch.get(userId) ?? 0) > now) return;
    nextFetch.set(userId, now + 60_000);
    fetchQueue.add(userId);
    if (fetchTimer === undefined) {
        fetchTimer = setTimeout(() => {
            fetchTimer = undefined;
            const batch = [...fetchQueue];
            fetchQueue.clear();
            for (let i = 0; i < batch.length; i += 50) void fetchDecorUsers(batch.slice(i, i + 50));
        }, 300);
    }
}

async function loadPresets(): Promise<void> {
    try {
        const res = await fetch(`${baseUrl()}/api/decorations/presets`);
        if (!res.ok || !active) return;
        const list = await res.json<DecorPreset[]>();
        if (Array.isArray(list)) presets = list;
    } catch (e) {
        log.error("Failed to fetch Decor presets", e);
    }
}

interface DecorationFile {
    name: string;
    bytes: Uint8Array;
}

function putDecoration(value: string, file?: DecorationFile) {
    const boundary = `----EquicordDecor${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`;
    const field = `--${boundary}\r\nContent-Disposition: form-data; name="${file ? "alt" : "hash"}"\r\n\r\n${value}\r\n--${boundary}--\r\n`;
    let body: string | Uint8Array = field;
    if (file) {
        const encoder = new TextEncoder();
        const filename = file.name.replace(/["\\\r\n]/g, "_");
        const type = /\.apng$/i.test(filename) ? "image/apng" : "image/png";
        const header = encoder.encode(`--${boundary}\r\nContent-Disposition: form-data; name="image"; filename="${filename}"\r\nContent-Type: ${type}\r\n\r\n`);
        const trailer = encoder.encode(`\r\n${field}`);
        body = new Uint8Array(header.length + file.bytes.length + trailer.length);
        body.set(header);
        body.set(file.bytes, header.length);
        body.set(trailer, header.length + file.bytes.length);
    }
    return fetchAuthApi("/users/@me/decoration", {
        method: "PUT",
        headers: { "Content-Type": `multipart/form-data; boundary=${boundary}` },
        body,
    });
}

async function selectDecoration(decoration: Decoration | null): Promise<void> {
    if (selectedDecoration === decoration) return;
    const meId = UserStore.getCurrentUser()?.id || "";
    if (!meId) return;
    try {
        await putDecoration(decoration?.hash ?? "null");
        if (!active || meId !== UserStore.getCurrentUser()?.id) return;
        ownRevision++;
        selectedDecoration = decoration;
        nextFetch.set(meId, Date.now() + DECORATION_FETCH_COOLDOWN);
        equicord.native.setMemberDecorations?.({ [meId]: decoration ? decorateUrl(decorationToAsset(decoration)) : null });
    } catch (e) {
        showToast?.("Could not update decoration", "danger");
        log.error("Failed to set Decor decoration", e);
    }
}

async function saveTokens(): Promise<void> {
    await DataStore.set(AUTH_KEY, { state: { tokens: authTokens }, version: 0 });
}

function openDecorOAuth(): void {
    const redirectUri = `${baseUrl()}/api/authorize`;
    const url = `https://discord.com/oauth2/authorize?client_id=${encodeURIComponent(clientId)}&response_type=code&scope=identify&redirect_uri=${encodeURIComponent(redirectUri)}`;
    openExternal?.(url);
}

function currentPreset(current: Decoration) {
    return presets.find(p => p.id === current.presetId)
        ?? presets.find(p => p.decorations?.some(d => d.hash === current.hash));
}

function openChangeDecorationModal(): void {
    const meId = UserStore.getCurrentUser()?.id;
    if (!meId) return;
    let page: "picker" | "guidelines" | "create" | "logout" | "delete" = "picker";
    let removing: Decoration | undefined;
    let name = "";
    let file: DecorationFile | undefined;
    let preview: string | undefined;
    let error = "";
    let busy = false;
    let closed = false;
    let trying: Decoration | null | undefined;
    const token = getToken();
    const authorized = () => active && UserStore.getCurrentUser()?.id === meId && !!token && token === getToken();
    const hasPending = () => ownDecorations.some(d => d.reviewed === false);

    const tile = (key: string, selected: boolean, children: Equicord.UiNode[], tooltip?: string): Equicord.UiNode => ({
        type: "stack",
        align: "center",
        justify: "center",
        width: 80,
        height: 80,
        radius: 8,
        border: true,
        active: selected,
        tooltip,
        hover: !tooltip,
        action: tooltip ? undefined : key === "create" ? "create" : `try:${key}`,
        contextAction: key === "none" || key === "create" ? undefined : `context:${key}`,
        children,
    });
    const decorationTile = (dec: Decoration, selected: boolean): Equicord.UiNode => tile(dec.hash, selected, [
        { type: "image", src: decorateUrl(decorationToAsset(dec)), size: 64, animated: dec.animated },
    ], dec.reviewed === false ? "Pending review" : undefined);

    const back: Equicord.CustomModalFooterButton = { label: "Cancel", variant: "secondary", action: "back" };
    const view = (): { title: string; body: Equicord.UiNode; footer: Equicord.CustomModalFooterButton[] } => {
        if (page === "logout" || page === "delete") {
            const logout = page === "logout";
            return {
                title: logout ? "Log Out" : "Delete Decoration",
                body: { type: "text", text: logout ? "Are you sure you want to log out of Decor?" : `Are you sure you want to delete ${removing?.alt || "this decoration"}?` },
                footer: [{ ...back, disabled: busy }, { label: logout ? "Log Out" : "Delete", variant: "danger", action: "confirm", disabled: busy }],
            };
        }
        const guidelines: Equicord.UiNode = { type: "button", id: "decor-guidelines", label: "Guidelines", action: "guidelines" };
        if (page === "guidelines") return {
            title: "Hold on",
            body: {
                type: "stack", gap: 8,
                children: [
                    { type: "text", text: "By submitting a decoration, you agree to the guidelines. Not reading these guidelines may get your account suspended from creating more decorations in the future." },
                    guidelines,
                ],
            },
            footer: [back, { label: "Continue", variant: "primary", action: "agree" }],
        };
        const me = UserStore.getCurrentUser();
        const avatar = me?.id ? avatarUrlFor(me.id, me) : undefined;
        if (page === "create") return {
            title: "Create Decoration",
            body: {
                type: "stack", gap: 12,
                children: [
                    { type: "notice", color: "warn", text: "Make sure your decoration does not violate the guidelines before submitting it." },
                    guidelines,
                    {
                        type: "row", gap: 16, align: "center",
                        children: [
                            {
                                type: "stack", flexGrow: 1, gap: 8,
                                children: [
                                    ...(error ? [{ type: "text" as const, text: error, color: "danger" }] : []),
                                    { type: "heading", title: "File" },
                                    { type: "row", gap: 8, align: "center", children: [
                                        { type: "text", text: file?.name || "Choose a file", flexGrow: 1 },
                                        { type: "button", id: "decor-browse", label: "Browse", action: "browse", disabled: busy },
                                    ] },
                                    { type: "text", text: "File should be APNG or PNG.", color: "muted" },
                                    { type: "heading", title: "Name" },
                                    { type: "input", id: "decor-name", placeholder: "Companion Cube", value: name, action: "name" },
                                    { type: "text", text: "This name will be used when referring to this decoration.", color: "muted" },
                                ],
                            },
                            { type: "avatar", userId: meId, name: avatar?.name, src: avatar?.url, size: 80, decorationSrc: preview },
                        ],
                    },
                ],
            },
            footer: [
                { label: "Discord Server", variant: "secondary", action: "discord-server" },
                { ...back, disabled: busy },
                { label: "Submit for Review", variant: "primary", action: "submit", disabled: !file || !name || busy || hasPending() },
            ],
        };
        const current = trying !== undefined ? trying : selectedDecoration;
        const presetHashes = new Set(presets.flatMap(p => (p.decorations ?? []).map(d => d.hash)));
        const own = ownDecorations.filter(d => !presetHashes.has(d.hash));
        const activePreset = current && currentPreset(current);
        const author = current?.authorId ? UserStore.getUser(current.authorId) : undefined;

        const sections: Equicord.UiNode[] = [
            { type: "heading", title: "Your Decorations", description: "You can delete your own decorations by right clicking on them." },
            {
                type: "row",
                gap: 8,
                wrap: true,
                children: [
                    tile("none", current === null, [{ type: "text", text: "None", color: "muted" }]),
                    ...own.map(d => decorationTile(d, current?.hash === d.hash)),
                    tile("create", false, [
                        { type: "icon", icon: "icons/PlusSmall.svg", size: 24 },
                        { type: "text", text: "Create", size: 12 },
                    ], hasPending() ? "You already have a decoration pending review" : undefined),
                ],
            },
        ];
        for (const preset of presets) {
            sections.push(
                {
                    type: "row",
                    gap: 4,
                    align: "center",
                    children: [
                        { type: "stack", flexGrow: 1, children: [{ type: "heading", title: preset.name, description: preset.description || undefined }] },
                        ...(preset.authorIds ?? []).slice(0, 5).map(id => ({ type: "avatar" as const, userId: id, size: 16 })),
                    ],
                },
                {
                    type: "row",
                    gap: 8,
                    wrap: true,
                    children: (preset.decorations ?? []).map(d => decorationTile(d, current?.hash === d.hash)),
                },
            );
        }

        const body: Equicord.UiNode = {
            type: "row",
            gap: 16,
            align: "start",
            children: [
                { type: "scroll", flexGrow: 1, maxHeight: 480, gap: 8, children: sections },
                {
                    type: "stack",
                    gap: 8,
                    width: 200,
                    children: [
                        {
                            type: "row",
                            height: 96,
                            align: "center",
                            justify: "center",
                            children: [{
                                type: "avatar", userId: me?.id, name: avatar?.name, src: avatar?.url, size: 80,
                                decorationSrc: current ? decorateUrl(decorationToAsset(current)) : undefined,
                            }],
                        },
                        ...(activePreset ? [{ type: "heading" as const, title: `Part of the ${activePreset.name} Preset` }] : []),
                        ...(current?.alt ? [{ type: "text" as const, text: current.alt, weight: 600 }] : []),
                        ...(current?.authorId ? [{ type: "text" as const, text: `Created by @${author?.global_name || author?.username || current.authorId}` }] : []),
                        ...(activePreset ? [{ type: "button" as const, id: "decor-copy-preset", label: "Copy Preset ID", action: "copy-preset" }] : []),
                    ],
                },
            ],
        };
        return {
            title: "Change Decoration",
            body,
            footer: [
                { label: "Discord Server", variant: "secondary", action: "discord-server" },
                { label: "Log Out", variant: "danger_secondary", action: "logout" },
                { label: "Cancel", variant: "secondary", action: "cancel" },
                { label: "Apply", variant: "primary", disabled: trying === undefined, action: "apply" },
            ],
        };
    };

    const modal = openModal({
        ...view(),
        size: "lg",
        onClose() {
            closed = true;
        },
        async onAction(action, value, pointer) {
            if (closed || !authorized() || busy) return;
            if (action === "cancel") {
                closed = true;
                modal.close();
                return;
            }
            if (action === "back") {
                page = "picker";
                removing = undefined;
                file = undefined;
                preview = undefined;
                name = "";
                error = "";
            } else if (action === "guidelines") {
                openExternal?.(GUIDELINES);
                return;
            } else if (action === "discord-server") {
                openExternal?.(`https://discord.gg/${INVITE_KEY}`);
                return;
            } else if (page === "logout" && action === "confirm") {
                ownRevision++;
                delete authTokens[meId];
                ownDecorations = [];
                selectedDecoration = null;
                void saveTokens();
                closed = true;
                modal.close();
                return;
            } else if (page === "delete" && action === "confirm" && removing) {
                const { hash } = removing;
                if (findDecorationByHash(hash)?.decoration.authorId !== meId) return;
                busy = true;
                modal.update(view());
                try {
                    await fetchAuthApi(`/decorations/${encodeURIComponent(hash)}`, { method: "DELETE" });
                    if (!authorized()) return;
                    ownRevision++;
                    ownDecorations = ownDecorations.filter(d => d.hash !== hash);
                    if (selectedDecoration?.hash === hash) {
                        selectedDecoration = null;
                        equicord.native.setMemberDecorations?.({ [meId]: null });
                    }
                    if (trying?.hash === hash) trying = undefined;
                } catch (e) {
                    showToast?.("Could not delete decoration", "danger");
                    log.error("Failed to delete Decor decoration", e);
                } finally {
                    busy = false;
                }
                removing = undefined;
                page = "picker";
            } else if (page === "guidelines" && action === "agree") {
                settings.store.agreedToGuidelines = true;
                page = "create";
            } else if (page === "create") {
                if (action === "name") {
                    name = value ?? "";
                    modal.update({ footer: view().footer });
                    return;
                }
                if (action === "browse") {
                    const picked = (await pickFiles({ accept: ".png,.apng" }).catch(() => null))?.[0];
                    if (!picked || closed || !authorized() || page !== "create") return;
                    preview = /\.a?png$/i.test(picked.name) ? modal.previewPng(picked.bytes) ?? undefined : undefined;
                    file = preview ? picked : undefined;
                    error = preview ? "" : "Choose a valid PNG or APNG up to 4 MB and 2048 x 2048 pixels.";
                } else if (action === "submit" && file && name && !hasPending()) {
                    busy = true;
                    error = "";
                    modal.update(view());
                    try {
                        const response = await putDecoration(name, file);
                        const created = await response.json<Decoration>();
                        if (!authorized()) return;
                        if (!created?.hash) throw new Error("Decor did not return a decoration.");
                        ownRevision++;
                        ownDecorations.push(created);
                        page = "picker";
                        file = undefined;
                        preview = undefined;
                        name = "";
                    } catch (e) {
                        error = e instanceof Error ? e.message : "Could not upload decoration";
                    } finally {
                        busy = false;
                    }
                } else return;
            } else if (page !== "picker") {
                return;
            } else if (pointer && action.startsWith("context:")) {
                const decoration = findDecorationByHash(action.slice(8))?.decoration;
                if (!decoration) return;
                const items: Equicord.UiMenuItem[] = [{
                    id: "copy-hash",
                    label: "Copy Decoration Hash",
                    icon: "icons/Copy.svg",
                    action: () => copyToClipboard?.(decoration.hash),
                }];
                if (decoration.authorId === meId) items.push({
                    id: "delete",
                    label: "Delete Decoration",
                    icon: "icons/Trash.svg",
                    danger: true,
                    action() {
                        if (closed || !authorized() || page !== "picker") return;
                        removing = decoration;
                        page = "delete";
                        modal.update(view());
                    },
                });
                openContextMenu(pointer, "decor-decoration-context-menu", items);
                return;
            } else if (action === "create" && !hasPending()) {
                page = settings.store.agreedToGuidelines ? "create" : "guidelines";
            } else if (action.startsWith("try:")) {
                const key = action.slice(4);
                const dec = key === "none" ? null : findDecorationByHash(key)?.decoration;
                if (dec === undefined || dec?.reviewed === false) return;
                trying = dec;
            } else if (action === "copy-preset") {
                const current = trying !== undefined ? trying : selectedDecoration;
                const id = current && currentPreset(current)?.id;
                if (!id) return;
                if (copyToClipboard?.(id)) showToast?.("Copied to clipboard!", "success");
                else showToast?.("Could not copy to clipboard", "danger");
                return;
            } else if (action === "logout") {
                page = "logout";
            } else if (action === "apply" && trying !== undefined) {
                busy = true;
                await selectDecoration(trying);
                closed = true;
                modal.close();
                return;
            } else return;
            if (!closed && authorized()) modal.update(view());
        },
    });
    const refresh = () => {
        if (!closed && authorized()) modal.update(view());
    };
    void fetchOwnDecorations().then(refresh);
    void loadPresets().then(refresh);
}

const settings = definePluginSettings({
    changeDecoration: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            if (!active) return { type: "text", text: "Enable Decor and restart your client to change your avatar decoration." };
            const authorized = Boolean(getToken());
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "row",
                        gap: 4,
                        children: [
                            { type: "button", id: "decor-change", label: "Change Decoration", variant: "primary", size: "small", action: "change" },
                            ...(selectedDecoration && authorized
                                ? [{ type: "button" as const, id: "decor-remove", label: "Remove Decoration", variant: "secondary" as const, size: "small" as const, action: "remove" }]
                                : []),
                        ],
                    },
                    ...(authorized
                        ? []
                        : [{ type: "input" as const, id: "decor-token", value: "", placeholder: "Decor token", sensitive: true, action: "set-token" }]),
                ],
            };
        },
        onAction(action: string, value?: string) {
            const meId = UserStore.getCurrentUser()?.id || "";
            if (action === "change") {
                if (getToken()) openChangeDecorationModal();
                else openDecorOAuth();
            } else if (action === "remove") {
                void selectDecoration(null);
            } else if (action === "set-token" && meId) {
                const tok = (value ?? "").trim();
                if (!tok) return;
                authTokens[meId] = tok;
                void saveTokens();
                void fetchOwnDecorations();
            }
        },
    },
    baseUrl: {
        type: OptionType.STRING,
        hidden: true,
        description: "Decor api url",
        default: DEFAULT_BASE_URL,
    },
    agreedToGuidelines: {
        type: OptionType.BOOLEAN,
        description: "Agreed to guidelines",
        hidden: true,
        default: false,
    },
});

definePlugin({
    name: "Decor",
    description: "Create and use your own custom avatar decorations, or pick your favorite from the presets.",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.FieryFlames],
    isVencord: true,
    isModified: true,
    settings,

    async start() {
        active = true;
        const saved = await DataStore.get<{ state?: { tokens?: Record<string, string> } } | string>(AUTH_KEY);
        if (!active) return;
        const persisted = typeof saved === "string" ? JSON.parse(saved) : saved;
        if (persisted?.state?.tokens) authTokens = { ...persisted.state.tokens };

        await loadConfig();
        if (!active) return;
        const meId = UserStore.getCurrentUser()?.id;
        if (meId) {
            queueUserFetch(meId, true);
            if (getToken()) void fetchOwnDecorations();
        }
    },

    stop() {
        active = false;
        if (fetchTimer !== undefined) {
            clearTimeout(fetchTimer);
            fetchTimer = undefined;
        }
        fetchQueue.clear();
        nextFetch.clear();
        equicord.native.setMemberDecorations?.(null);
        presets = [];
        ownDecorations = [];
        selectedDecoration = null;
        cdnUrl = DEFAULT_CDN_URL;
        clientId = DEFAULT_CLIENT_ID;
    },

    renderMemberListDecorator({ user, type }) {
        if (type === "guild" && user?.id) queueUserFetch(user.id);
        return null;
    },

    gateway: {
        READY() {
            const meId = UserStore.getCurrentUser()?.id;
            if (meId) {
                ownDecorations = [];
                selectedDecoration = null;
                queueUserFetch(meId, true);
                if (getToken()) void fetchOwnDecorations();
            }
        },
        MESSAGE_CREATE(data) {
            if (data?.author?.id) queueUserFetch(String(data.author.id));
        },
        MESSAGE_UPDATE(data) {
            if (data?.author?.id) queueUserFetch(String(data.author.id));
        },
        GUILD_MEMBER_ADD(data) {
            if (data?.user?.id) queueUserFetch(String(data.user.id));
        },
        USER_UPDATE(data) {
            if (data?.id) queueUserFetch(String(data.id));
        },
    },
});
