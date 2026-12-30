import { ChannelStore, UserStore } from "@api/Stores";
import type { DiffPart } from "./diff";

type Span = DiffPart & { bold?: boolean; link?: boolean; code?: boolean };

// Keep the stored source and clipboard content intact. GPUI markdown nodes
// handle timestamps but hand ordinary emphasis markers straight to the font.
export function spans(part: DiffPart): Span[] {
    const result: Span[] = [];
    // Hide spoilers even when the surrounding emphasis is parsed as a single span.
    const source = part.text.replace(/\|\|[\s\S]*?\|\|/g, "[Spoiler]");
    const token = /\x60\x60\x60(?:[\w+-]*\n)?([\s\S]*?)\x60\x60\x60|\x60([^\n\x60]+)\x60|(\*\*|\*|~~|\b__?)([^\n]+?)\3|\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)|https?:\/\/[^\s<>]+|<(@!?|#)(\d+)>|<a?:(\w+):\d+>/g;
    let end = 0;
    for (const match of source.matchAll(token)) {
        const [raw, block, code, marker, body, label, url, mention, id, emoji] = match;
        if (match.index > end) result.push({ ...part, text: source.slice(end, match.index) });
        end = match.index + raw.length;
        if (block !== undefined || code !== undefined) result.push({ ...part, text: block ?? code, code: true });
        else if (marker) result.push({
            ...part, bold: marker === "**",
            text: marker === "~~" ? Array.from(body, c => c + "\u0336").join("") : body,
        });
        else if (mention) result.push({ ...part, link: true, text: mention === "#"
            ? "#" + (ChannelStore.getChannel(id)?.name ?? id)
            : "@" + (UserStore.getUser(id)?.username ?? id) });
        else if (emoji) result.push({ ...part, text: ":" + emoji + ":" });
        else result.push({ ...part, text: label ? label + " (" + url + ")" : raw, link: true });
    }
    if (end < source.length) result.push({ ...part, text: source.slice(end) });
    return result;
}

export function messageBody(text: string, color = "theme:text-default", size = 14): Equicord.UiNode {
    const parts = spans({ type: "unchanged", text });
    const lines: Equicord.UiNode[] = [];
    let children: Equicord.UiNode[] = [];
    function finish() {
        lines.push({ type: "row", wrap: true, gap: 0, children: children.length ? children : [{ type: "text", text: " " }] });
        children = [];
    }
    for (const part of parts) {
        if (part.code) {
            children.push({ type: "code", text: part.text, size });
            continue;
        }
        for (const [i, line] of part.text.split("\n").entries()) {
            if (i) finish();
            if (line) children.push({ type: "markdown", text: line, size, weight: part.bold ? 700 : 400,
                color: part.link ? "theme:text-link" : color });
        }
    }
    finish();
    return { type: "stack", gap: 2, children: lines };
}
