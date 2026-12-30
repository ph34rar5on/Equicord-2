// Keep action IDs, stored values and search syntax independent of the visible language.
const domains = {
    common: ["Appearance", "Filters", "Preview", "Advanced", "Delete", "Details", "Jump to Message",
        "Reset", "Collapse", "Remove", "Channel", "Server", "edited", "Copy", "Show", "Back", "View Profile",
        "Copy User ID", "Copy Message ID", "Copy Server ID", "Copy Channel ID", "No results found", "Unknown", "Search"],
    shared: ["Deleted"],
    search: ["user", "image", "video", "link", "embed"],
    app: ["Load more", "Content", "Server ID", "Sent", "History", "Show spoiler content"],
    settings_guild: ["File", "Import"],
    clips: ["Export"],
    devtools: ["Sort by: Newest", "Sort by: Oldest"],
};
const aliases: Record<string, string> = {
    "Jump to message": "Jump to Message",
    "Load More": "Load more",
    Edited: "edited",
    User: "user",
    "Open profile": "View Profile",
    "Back to results": "Back",
    "Sort Oldest First": "Sort by: Oldest",
    "Sort Newest First": "Sort by: Newest",
    "Reveal spoilers": "Show spoiler content",
    "Import Logs": "Import",
    "Export Logs": "Export",
    "View edit history": "History",
    Attachment: "File",
    attachment: "File",
};

let locale: string | undefined;
let labels: Record<string, string> = {};

export function refreshLocale(): boolean {
    const next = equicord.userSettings.getSetting<string>("localization", "locale") ?? "en-US";
    if (locale === next) return false;
    locale = next;
    labels = equicord.userSettings.nativeLabels(domains);
    if (labels.Search) labels["Search messages, from:username, in:channel, has:image"] = labels.Search + " · from:username, in:channel, has:image";
    if (labels.edited) labels["(edited)"] = "(" + labels.edited + ")";
    if (labels.Copy) labels["Copy {0}"] = labels.Copy + " {0}";
    if (labels.File) labels["(attachment)"] = "(" + labels.File + ")";
    if (labels["No results found"]) labels["No results in {0}."] = labels["No results found"] + " \u00b7 {0}";
    if (labels.Deleted && labels.Show) labels["Deleted message · Show"] = labels.Deleted + " · " + labels.Show;
    return true;
}

export function t(source: string, ...values: (string | number)[]): string {
    const text = labels[aliases[source] ?? source] ?? source;
    return values.length ? text.replace(/\{(\d+)\}/g, (token, index) => String(values[Number(index)] ?? token)) : text;
}
