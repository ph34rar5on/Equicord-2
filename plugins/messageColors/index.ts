import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const RenderType = {
    BLOCK: 0,
    FOREGROUND: 1,
    BACKGROUND: 2,
} as const;

const BlockDisplayType = {
    LEFT: 0,
    RIGHT: 1,
    BOTH: 2,
} as const;

const settings = definePluginSettings({
    renderType: {
        type: OptionType.SELECT,
        description: "How to render colors",
        default: RenderType.FOREGROUND,
        options: [
            { label: "Text color", value: RenderType.FOREGROUND, default: true },
            { label: "Block nearby", value: RenderType.BLOCK },
            { label: "Background color", value: RenderType.BACKGROUND },
        ],
    },
    enableShortHexCodes: {
        type: OptionType.BOOLEAN,
        description: "Enable 3 char hex-code like #39f",
        default: true,
    },
    blockView: {
        type: OptionType.SELECT,
        description: "Where to display colored block",
        default: BlockDisplayType.RIGHT,
        options: [
            { label: "Right side", value: BlockDisplayType.RIGHT, default: true },
            { label: "Left side", value: BlockDisplayType.LEFT },
            { label: "Both sides", value: BlockDisplayType.BOTH },
        ],
        disabled: (): boolean => settings.store.renderType !== RenderType.BLOCK,
    },
});

const tokens = /https?:\/\/\S+|#[\da-f]{6}\b|#[\da-f]{3}\b|\b(?:rgba?|hsl)\([^()\n]{1,64}\)/gi;

function parseColor(token: string) {
    if (token.startsWith("#")) {
        if (token.length === 4 && !settings.store.enableShortHexCodes) return;
        const hex = token.length === 4 ? token.slice(1).replace(/./g, digit => digit + digit) : token.slice(1);
        return [0, 2, 4].map(i => parseInt(hex.slice(i, i + 2), 16));
    }
    const parts = token.slice(token.indexOf("(") + 1, -1).trim().split(/\s*[,/]\s*|\s+/);
    if (/^hsla?/i.test(token)) parts[0] = parts[0].replace(/°$/, "");
    if (parts.length !== (/^rgba/i.test(token) ? 4 : 3)) return;
    if (parts.slice(0, 3).some(p => !/^\d+%?$/.test(p))) return;
    const values = parts.map(parseFloat);
    const rgb = token[0].toLowerCase() === "r";
    let channels: number[];
    if (rgb) {
        if (parts.slice(0, 3).some(p => p.endsWith("%"))) return;
        channels = values.slice(0, 3);
        if (channels.some(n => n > 255)) return;
    } else {
        const [h, s, l] = values;
        if (parts[0].endsWith("%") || s > 100 || l > 100) return;
        const amplitude = s / 100 * Math.min(l, 100 - l);
        channels = [0, 8, 4].map(offset => {
            const k = (offset + h / 30) % 12;
            return (l - amplitude * Math.max(-1, Math.min(k - 3, 9 - k, 1))) * 255 / 100;
        });
    }
    if (parts.length === 4) {
        if (!/^[+-]?(?:\d*\.)?\d+$/.test(parts[3])) return;
        channels.push(Math.min(1, Math.max(0, values[3])) * 255);
    }
    return channels.map(Math.round);
}

function preview(text: string, channels: number[]): Equicord.UiNode {
    const color = "#" + channels.map(n => n.toString(16).padStart(2, "0")).join("");
    const { renderType, blockView } = settings.store;
    if (renderType === RenderType.FOREGROUND) return { type: "text", text, color };
    if (renderType === RenderType.BACKGROUND) {
        const [r, g, b] = channels;
        const light = /^hsla?/i.test(text)
            ? (Math.max(r, g, b) + Math.min(r, g, b)) / 2
            : (r * 2126 + g * 7152 + b * 722) / 10000;
        const dark = light < 115;
        return { type: "badge", text, bg: color, color: dark ? "#ffffff" : "#000000" };
    }
    const block: Equicord.UiNode = { type: "text", text: "■", color, size: 16 };
    const children: Equicord.UiNode[] = [{ type: "text", text }];
    if (blockView !== BlockDisplayType.RIGHT) children.unshift(block);
    if (blockView !== BlockDisplayType.LEFT) children.push(block);
    return { type: "row", align: "center", gap: 4, children };
}

definePlugin({
    name: "MessageColors",
    description: "Displays color codes like #FF0042 inside of messages",
    tags: ["Appearance", "Chat"],
    authors: [EquicordDevs.Hen],
    settings,

    renderMessageAccessory({ message }) {
        const content = message?.content;
        if (!content || !/[#rh]/i.test(content)) return null;
        const visible = content.replace(/\\.|\|\|[\s\S]*?(?:\|\||$)|```[\s\S]*?(?:```|$)|``[^\n]*?``|`[^`\n]*`|\[[^\[\]\n]*\]\(\s*<?https?:\/\/[^\n)]*\)/gi, " ");
        const children: Equicord.UiNode[] = [];
        const seen = new Set<string>();
        for (const [text] of visible.matchAll(tokens)) {
            if (text.includes("://") || seen.has(text)) continue;
            const color = parseColor(text);
            if (!color) continue;
            seen.add(text);
            children.push(preview(text, color));
            if (children.length === 12) break;
        }
        return children.length ? { type: "row", gap: 8, wrap: true, children } : null;
    },
});
