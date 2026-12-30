import { addMessageAccessory, refreshMessageAccessories, removeMessageAccessory } from "@api/MessageAccessories";
import { MessageStore } from "@api/Stores";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast, transcribeVoiceMessage } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const CACHE_KEY = "whisperCache";
const IS_VOICE_MESSAGE = 1 << 13;

const LEGACY_MODELS: Record<string, string> = {
    "Xenova/whisper-tiny": "onnx-community/whisper-tiny",
    "Xenova/whisper-base": "onnx-community/whisper-base",
    "Xenova/whisper-small": "onnx-community/whisper-small",
    "Xenova/whisper-medium": "onnx-community/whisper-large-v3-turbo",
};

let running = false;
let pending: { id: string; messageId: string; key: string; } | undefined;

function getCache(): Record<string, string> {
    const raw = Storage.get<unknown>(CACHE_KEY, {});
    return raw && typeof raw === "object" && !Array.isArray(raw) ? (raw as Record<string, string>) : {};
}

function getCacheByteSize(cache: Record<string, string>): number {
    let bytes = 0;
    for (const [k, v] of Object.entries(cache)) {
        if (typeof v === "string") bytes += new TextEncoder().encode(k + v).length;
    }
    return bytes;
}

function formatSize(bytes: number): string {
    if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
    if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${bytes} B`;
}

function findVoiceAttachment(msg?: Record<string, any>): Record<string, any> | undefined {
    if (!msg || !Array.isArray(msg.attachments)) return undefined;
    const isVoice = (Number(msg.flags ?? 0) & IS_VOICE_MESSAGE) !== 0;
    return msg.attachments.find((att: Record<string, any>) => {
        const ogg = /^audio\/ogg\b/i.test(att?.content_type ?? "") || /\.ogg$/i.test(att?.filename ?? "");
        return ogg || Boolean(att?.waveform) || (isVoice && String(att?.content_type ?? "").startsWith("audio/"));
    });
}

function cacheKey(messageId: string) {
    const { selectedModel, language, translate, useGpu, quantized } = settings.store;
    return [messageId, selectedModel, !useGpu && quantized ? "q5" : "full", language.trim().toLowerCase() || "auto", translate ? "translate" : "transcribe"].join(":");
}

function transcript(message: Record<string, any>, attachment: Record<string, any>) {
    const cache = getCache();
    const legacy = !settings.store.translate && settings.store.language === "auto";
    const text = cache[cacheKey(message.id)] || (legacy && (cache[message.id] || cache[attachment.url]));
    return typeof text === "string" && text.trim() ? text : undefined;
}

function displayTranscript(messageId: string, text: string) {
    if (settings.store.embed) {
        refreshMessageAccessories(messageId);
        return;
    }
    confirmAction({
        title: settings.store.translate ? "Voice Message Translation" : "Voice Message Transcription",
        body: text,
        confirmText: "Copy Text",
        onConfirm() {
            if (copyToClipboard?.(text)) showToast?.("Copied transcription to clipboard.", "success");
        },
    });
}

const settings = definePluginSettings({
    embed: {
        onChange: () => refreshMessageAccessories(),
        type: OptionType.BOOLEAN,
        description: "Display transcription directly in the voice message attachment instead of a modal.",
        default: false,
        restartNeeded: false,
    },
    maintainHorizontal: {
        onChange: () => refreshMessageAccessories(),
        type: OptionType.BOOLEAN,
        description: "Maintain horizontal size for the embedded transcription box and expand vertically.",
        default: false,
        restartNeeded: false,
    },
    language: {
        type: OptionType.STRING,
        description: "Spoken language code, or auto to detect it.",
        default: "auto",
        onChange: () => refreshMessageAccessories(),
    },
    translate: {
        type: OptionType.BOOLEAN,
        description: "Translate speech into English.",
        default: false,
        onChange: () => refreshMessageAccessories(),
    },
    selectedModel: {
        onChange: () => refreshMessageAccessories(),
        type: OptionType.SELECT,
        description: "Whisper.cpp model. Missing models download after confirmation.",
        options: [
            { label: "Tiny (Fastest, lowest accuracy)", value: "onnx-community/whisper-tiny" },
            { label: "Base (Recommended)", value: "onnx-community/whisper-base", default: true },
            { label: "Small", value: "onnx-community/whisper-small" },
            { label: "Large v3 Turbo (Best accuracy, GPU recommended)", value: "onnx-community/whisper-large-v3-turbo" },
        ],
        restartNeeded: false,
    },
    useGpu: {
        onChange: () => refreshMessageAccessories(),
        type: OptionType.BOOLEAN,
        description: "Allow GPU acceleration with a compatible whisper-cli build.",
        default: true,
        restartNeeded: false,
    },
    quantized: {
        onChange: () => refreshMessageAccessories(),
        type: OptionType.BOOLEAN,
        description: "Use quantized models when running on CPU (smaller size, slight quality loss).",
        default: true,
        restartNeeded: false,
    },
    deleteModalFiles: {
        type: OptionType.COMPONENT,
        description: "Clear saved transcripts.",
        render(): Equicord.UiNode {
            const cache = getCache();
            const count = Object.keys(cache).length;
            const sizeLabel = formatSize(getCacheByteSize(cache));
            return {
                type: "row",
                gap: 8,
                justify: "between",
                children: [
                    {
                        type: "text",
                        text: count > 0
                            ? `${count} cached transcription(s) stored locally (${sizeLabel})`
                            : "No cached transcriptions stored locally",
                        color: "muted",
                    },
                    {
                        type: "button",
                        id: "vmt-clear-cache",
                        label: `Clear transcripts (${sizeLabel})`,
                        icon: "icons/Trash.svg",
                        variant: "danger",
                        disabled: count === 0,
                        action: "clear",
                    },
                ],
            };
        },
        onAction(action: string) {
            if (action === "clear") {
                pending = undefined;
                Storage.set(CACHE_KEY, {});
                refreshMessageAccessories();
                showToast?.("Cleared transcripts.", "success");
            }
        },
    },
});

async function handleTranscribeClick(event: Equicord.UiClickEvent): Promise<void> {
    const msg = await getContextMessage(event);
    if (!running) return;
    const att = findVoiceAttachment(msg);
    if (!msg || !att) {
        showToast?.("VoiceMessageTranscriber: no voice message attachment on this message.", "info");
        return;
    }
    const cached = transcript(msg, att);
    if (cached) return displayTranscript(msg.id, cached);
    if (!transcribeVoiceMessage || !att.url) {
        showToast?.("Voice transcription is unavailable.", "critical");
        return;
    }
    const messageId = String(msg.id);
    const id = `${messageId}:${Date.now()}`;
    const { selectedModel, useGpu, quantized, language, translate } = settings.store;
    const key = cacheKey(messageId);
    const request = {
        id, url: att.url, model: selectedModel, gpu: useGpu, quantized,
        language: language.trim().toLowerCase() || "auto", translate,
    };
    function start(download?: string) {
        if (!running || !transcribeVoiceMessage) return;
        try {
            const result = transcribeVoiceMessage({ ...request, download });
            if (!result) {
                showToast?.("A transcription is already running.", "info");
                return;
            }
            if (typeof result === "object") {
                confirmAction({
                    title: "Download Whisper Model",
                    body: `Download ${result.file} (${formatSize(result.bytes)}) from Hugging Face? Audio stays on this device.`,
                    confirmText: "Download",
                    onConfirm: () => start(result.file),
                });
                return;
            }
            pending = { id, messageId, key };
            showToast?.(download ? "Downloading Whisper model..." : "Transcribing on this device...", "info");
        } catch {
            showToast?.("Could not start voice transcription.", "critical");
        }
    }
    start();
}

definePlugin({
    name: "VoiceMessageTranscriber",
    description: "Transcribes voice messages locally using FFmpeg and whisper-cli.",
    tags: ["Chat", "Media", "Utility", "Voice"],
    authors: [Devs.TheSun, EquicordDevs.tt],
    settings,

    start() {
        running = true;
        const migrated = LEGACY_MODELS[String(settings.store.selectedModel)];
        if (migrated) {
            settings.store.selectedModel = migrated as typeof settings.store.selectedModel;
        }

        addMessageAccessory("VoiceMessageTranscriber", ({ message }) => {
            if (!settings.store.embed) return null;
            const att = findVoiceAttachment(message);
            if (!att) return null;
            const text = transcript(message, att);
            if (!text) return null;
            return {
                type: "stack", gap: 4, width: settings.store.maintainHorizontal ? 300 : undefined,
                children: [
                    { type: "text", text, size: 13 },
                    { type: "button", id: "copy", label: "Copy Transcript", action: "copy", size: "small" },
                ],
            };
        }, undefined, ({ channelId, messageId, action }) => {
            if (action !== "copy" || !channelId || !messageId) return;
            const message = MessageStore.getMessage(channelId, messageId);
            const att = findVoiceAttachment(message);
            if (!message || !att) return;
            const text = transcript(message, att);
            if (text && copyToClipboard?.(text)) showToast?.("Copied transcription to clipboard.", "success");
        });
    },

    gateway: {
        "equicord:voice-transcript"({ id, text, error }: { id: string; text?: string; error?: string; }) {
            if (!running || !pending || pending.id !== id) return;
            const { messageId, key } = pending;
            pending = undefined;
            if (!text?.trim()) {
                showToast?.(error || "No speech detected.", "critical");
                return;
            }
            Storage.set(CACHE_KEY, { ...getCache(), [key]: text });
            if (key === cacheKey(messageId)) displayTranscript(messageId, text);
        },
    },

    messagePopoverButton: {
        icon: "icons/Transcript.svg",
        render(message) {
            if (!findVoiceAttachment(message)) return null;
            return { icon: "icons/Transcript.svg", label: settings.store.translate ? "Translate Voice Message" : "Voice Transcript", onClick: handleTranscribeClick };
        },
    },

    stop() {
        running = false;
        pending = undefined;
        removeMessageAccessory("VoiceMessageTranscriber");
    },
});
