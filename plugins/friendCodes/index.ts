import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const INVITES_URL = "/users/@me/invites";

interface FriendCode {
    code: string;
    expires_at: string | null;
    uses?: number;
    max_uses?: number;
}

const settings = definePluginSettings({
    friendCodes: {
        type: OptionType.COMPONENT,
        description: "Create, copy and revoke your friend codes.",
        render(): Equicord.UiNode {
            return { type: "button", id: "friend-codes-open", label: "Manage Friend Codes", variant: "primary", size: "small", action: "open" };
        },
        onAction(action: string) {
            if (action === "open") openFriendCodes();
        },
    },
});

let modal: Equicord.CustomModalHandle | undefined;

function codeCard({ code, expires_at, uses, max_uses }: FriendCode): Equicord.UiNode {
    const expires = expires_at ? `Expires <t:${Math.floor(Date.parse(expires_at) / 1000)}:R>` : "Never expires";
    return {
        type: "card",
        bordered: true,
        padding: 12,
        children: [{
            type: "row",
            gap: 8,
            align: "center",
            justify: "between",
            children: [
                {
                    type: "stack",
                    gap: 4,
                    children: [
                        { type: "text", text: code, weight: 600 },
                        { type: "markdown", text: `${expires} • ${uses ?? 0}/${max_uses || "∞"} uses`, size: 12, color: "muted" },
                    ],
                },
                { type: "button", id: `friend-code-${code}`, label: "Copy Link", icon: "icons/Copy.svg", size: "small", variant: "secondary", action: `copy:${code}` },
            ],
        }],
    };
}

function openFriendCodes() {
    modal?.close();
    let codes: FriendCode[] | undefined;
    let error = "";
    let busy = false;

    const body = (): Equicord.UiNode => ({
        type: "stack",
        gap: 12,
        children: [
            ...(error ? [{ type: "notice" as const, color: "danger" as const, text: error }] : []),
            codes?.length
                ? { type: "scroll", id: "friend-codes", gap: 8, maxHeight: 360, children: codes.map(codeCard) }
                : { type: "text", text: codes ? "You don't have any friend codes yet." : error ? "" : "Loading...", color: "muted" },
        ],
    });
    const footer = (): Equicord.CustomModalFooterButton[] => [
        { id: "friend-codes-revoke", label: "Revoke All", variant: "danger", disabled: busy || !codes?.length, action: "revoke" },
        { id: "friend-codes-create", label: "Create Friend Code", variant: "primary", disabled: busy, action: "create" },
    ];
    const run = async (task: () => Promise<void>) => {
        if (busy) return;
        busy = true;
        error = "";
        current.update({ body: body(), footer: footer() });
        try {
            await task();
        } catch (e) {
            error = e instanceof Error ? e.message : String(e);
        }
        busy = false;
        current.update({ body: body(), footer: footer() });
    };
    const load = async () => {
        codes = (await RestAPI.get<FriendCode[]>(INVITES_URL)).body;
    };

    const current = openModal({
        title: "Friend Codes",
        size: "md",
        body: body(),
        footer: footer(),
        onAction(action) {
            if (action.startsWith("copy:")) {
                if (copyToClipboard?.(`https://discord.gg/${action.slice(5)}`)) showToast?.("Copied friend code!", "success");
            } else if (action === "create") {
                void run(async () => {
                    await RestAPI.post({ url: INVITES_URL, body: {} });
                    await load();
                });
            } else if (action === "revoke") {
                void run(async () => {
                    await RestAPI.del(INVITES_URL);
                    codes = [];
                });
            }
        },
        onClose() {
            if (modal === current) modal = undefined;
        },
    });
    modal = current;
    void run(load);
}

definePlugin({
    name: "FriendCodes",
    description: "Generate FriendCodes to easily add friends",
    tags: ["Friends", "Utility"],
    authors: [Devs.HypedDomi],
    settings,
    toolboxActions: {
        "Manage Friend Codes": openFriendCodes,
    },

    stop() {
        modal?.close();
        modal = undefined;
    },
});
