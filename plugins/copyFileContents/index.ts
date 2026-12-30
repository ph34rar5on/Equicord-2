import { addMessageAccessory, refreshMessageAccessories, removeMessageAccessory } from "@api/MessageAccessories";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const TEXT_MIME_RE = /^(?:text\/|application\/(?:json|xml|javascript|typescript|x-javascript|x-yaml|yaml|toml|x-sh|sql))/i;
const TEXT_EXT_RE = /\.(?:txt|md|markdown|json|jsonc|js|mjs|cjs|ts|mts|cts|jsx|tsx|rs|py|log|csv|tsv|xml|ya?ml|toml|css|scss|less|html?|sh|bash|zsh|bat|cmd|ps1|c|h|cpp|cc|cxx|hpp|cs|java|kt|kts|go|rb|php|sql|ini|cfg|conf|env|diff|patch|vue|svelte|lua|zig|swift|gradle|properties|gitignore|dockerfile|makefile|lock)$/i;
const MAX_COPY_BYTES = 5 * 1024 * 1024;

interface TextFile {
    id: string;
    filename: string;
    url?: string;
    proxy_url?: string;
    content_type?: string;
    size?: number;
}

interface FileMessage {
    attachments?: TextFile[];
    message_snapshots?: { message?: { attachments?: TextFile[]; }; }[];
}

function textFiles(message: FileMessage & Record<string, unknown>): TextFile[] {
    const direct = message.attachments ?? [];
    const forwarded = message.message_snapshots?.flatMap(snapshot => snapshot.message?.attachments ?? []) ?? [];
    return [...direct, ...forwarded].filter(file =>
        file.id && (file.url || file.proxy_url) && (TEXT_MIME_RE.test(file.content_type ?? "") || TEXT_EXT_RE.test(file.filename))
    );
}

let generation = 0;
let nativePreview = false;
let preview: { id: string; modal: Equicord.CustomModalHandle; } | undefined;
let previewRequest = 0;
const copied = new Map<string, number>();
const pending = new Set<string>();

function copyFooter(id: string): Equicord.CustomModalFooterButton[] {
    const done = copied.has(id);
    return [{
        label: done ? "Copied!" : "Copy File Contents", action: "copy", variant: "primary",
        icon: done ? "icons/CheckmarkSmall.svg" : "icons/Copy.svg", disabled: done,
    }];
}

function copyText(messageId: string, id: string, text: string) {
    if (copied.has(id)) return;
    if (!copyToClipboard?.(text)) {
        showToast?.("Could not copy file contents.", "critical");
        return;
    }
    showToast?.("Copied to clipboard!", "success");
    copied.set(id, setTimeout(() => {
        copied.delete(id);
        if (preview?.id === id) preview.modal.update({ footer: copyFooter(id) });
        refreshMessageAccessories(messageId);
    }, 2000));
    if (preview?.id === id) preview.modal.update({ footer: copyFooter(id) });
    refreshMessageAccessories(messageId);
}

async function readFile(channelId: string, messageId: string, id: string, showPreview: boolean, cached?: FileMessage & Record<string, unknown>) {
    if (pending.has(id) || (!showPreview && copied.has(id))) return;
    const session = generation;
    const request = showPreview ? ++previewRequest : 0;
    pending.add(id);
    try {
        const message = cached ?? await getContextMessage({ channelId, messageId });
        if (!message || generation !== session) return;
        const file = textFiles(message).find(entry => entry.id === id);
        if (!file) throw new Error();
        const url = (file.url || file.proxy_url || "").replace(/^http:/, "https:");
        if (!url.startsWith("https://")) throw new Error();
        if ((file.size ?? 0) > MAX_COPY_BYTES) return showToast?.("File too large to copy", "warning");
        const response = await fetch(url);
        if (!response.ok) throw new Error();
        const bytes = await response.bytes();
        if (generation !== session || (showPreview && request !== previewRequest)) return;
        if (bytes.length > MAX_COPY_BYTES) return showToast?.("File too large to copy", "warning");
        const text = new TextDecoder().decode(bytes);
        if (!showPreview) return copyText(messageId, id, text);
        preview?.modal.close();
        const modal = openModal({
            title: file.filename,
            size: "lg",
            body: { type: "scroll", id: "text-preview", maxHeight: 520, children: [{ type: "code", text }] },
            footer: copyFooter(id),
            onAction(action) {
                if (action === "copy" && preview?.modal === modal) copyText(messageId, id, text);
            },
            onClose() {
                if (preview?.modal === modal) preview = undefined;
            },
        });
        if (modal.native) preview = { id, modal };
    } catch {
        if (session === generation && (!showPreview || request === previewRequest)) showToast?.("Could not read this attachment.", "critical");
    } finally {
        if (session === generation) pending.delete(id);
    }
}

definePlugin({
    name: "CopyFileContents",
    description: "Adds a button to text file attachments to copy their contents",
    tags: ["Utility"],
    authors: [Devs.Obsidian, Devs.Nuckyz],
    isVencord: true,

    messagePopoverButton: {
        icon: "icons/Copy.svg",
        render(message) {
            if (nativePreview) return null;
            const files = textFiles(message);
            if (message.author && files.length !== 1) return null;
            const file = files[0];
            const done = copied.has(file?.id);
            const tooLarge = (file?.size ?? 0) > MAX_COPY_BYTES;
            return {
                label: "Copy File Contents",
                icon: done ? "icons/CheckmarkSmall.svg" : "icons/Copy.svg",
                tooltipText: done ? "Copied!" : tooLarge ? "File too large to copy" : "Copy File Contents",
                disabled: tooLarge,
                async onClick(event) {
                    const { channelId, messageId } = event;
                    if (!channelId || !messageId) return;
                    const session = generation;
                    const msg = await getContextMessage(event);
                    if (!msg || session !== generation) return;
                    const files = textFiles(msg);
                    if (files.length === 1) await readFile(channelId, messageId, files[0].id, false, msg);
                },
            };
        },
    },

    start() {
        nativePreview = equicord.native.setCopyFileContents?.(true) === true;
        if (nativePreview) return;
        addMessageAccessory("CopyFileContents", ({ message, channelId, messageId }) => {
            const files = textFiles(message);
            if (!files.length) return null;
            return {
                type: "row", gap: 6, wrap: true,
                children: files.map((file): Equicord.UiNode => {
                    const key = channelId + ":" + messageId + ":" + file.id;
                    const done = copied.has(file.id);
                    if ((file.size ?? 0) > MAX_COPY_BYTES) {
                        return { type: "text", text: file.filename + " · File too large to copy", color: "muted" };
                    }
                    return {
                        type: "row", gap: 2, children: [
                            { type: "button", id: "preview:" + key, label: file.filename, action: "preview:" + key, size: "small" },
                            {
                                type: "button", id: "copy:" + key, label: "", action: "copy:" + key,
                                icon: done ? "icons/CheckmarkSmall.svg" : "icons/Copy.svg",
                                tooltip: done ? "Copied!" : "Copy File Contents · " + file.filename,
                            },
                        ],
                    };
                }),
            };
        }, undefined, event => {
            const [kind, channelId, messageId, id] = (event.action ?? "").split(":");
            if (!channelId || !messageId || !id || (kind !== "copy" && kind !== "preview")) return;
            void readFile(channelId, messageId, id, kind === "preview");
        });
    },

    stop() {
        if (nativePreview) {
            equicord.native.setCopyFileContents?.(false);
            nativePreview = false;
            return;
        }
        generation++;
        removeMessageAccessory("CopyFileContents");
        preview?.modal.close();
        preview = undefined;
        for (const timer of copied.values()) clearTimeout(timer);
        copied.clear();
        pending.clear();
    },
});
