import { t } from "./i18n";
import { definePluginSettings } from "@api/Settings";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import { OptionType } from "@utils/types";

export const BLOCKED_EXTS = new Set([
    "com", "exe", "dll", "ocx", "ps1", "ps1xml", "ps2", "ps2xml", "psc1", "psc2",
    "msh", "msh1", "msh2", "mshxml", "msh1xml", "msh2xml", "js", "jse", "vbs", "vb",
    "vbe", "cmd", "bat", "hta", "inf", "reg", "pif", "scr", "cpl", "scf", "msc", "pol",
    "hlp", "chm", "ws", "wsf", "wsc", "wsh", "jar", "z", "bz2", "cab", "tar", "ace",
    "msi", "msp", "mst", "msu", "ppkg", "bak", "tmp", "ost", "pst", "pkg", "iso", "img",
    "vhd", "vhdx", "application", "lock", "lck", "sln", "cs", "csproj", "resx", "config",
    "resources", "pdb", "manifest", "doc", "dot", "wbk", "xls", "xlt", "xlm", "xla",
    "ppt", "pot", "pps", "ade", "adp", "mdb", "cdb", "mda", "mdn", "mdt", "mdf", "mde",
    "ldb", "wps", "xlsb", "xlam", "xll", "xlw", "ppam",
]);

interface Controls {
    accountId(): string | null;
    count(): number;
    clear(): void;
    refreshAllLoggedRows(): void;
    refreshRestoration(): void;
    openExceptions(): void;
    openLogsModal(): void;
    handleImportLogs(): Promise<void>;
    handleExportLogs(): Promise<void>;
    files(action: Parameters<NonNullable<typeof equicord.native.messageLoggerFiles>>[1]): void;
}

export function createSettings(controls: Controls) {
    const {
        accountId, count, clear, refreshAllLoggedRows, openExceptions,
        openLogsModal, handleImportLogs, handleExportLogs, files,
    } = controls;
    const settings = definePluginSettings({
        openLogs: {
            get section() { return t("Logging"); },
            get displayName() { return t("Message history"); },
            type: OptionType.COMPONENT,
            get description() { return t("Search deletions, edits and ghost pings."); },
            render(): Equicord.UiNode {
                return { type: "button", id: "mle-open", label: t("Open Logs ({0})", count()), icon: "icons/PaperClock.svg", variant: "primary", action: "open" };
            },
            onAction(action: string) {
                if (action === "open") openLogsModal();
            },
        },
        logDeletes: {
            onChange: controls.refreshRestoration,
            get section() { return t("Logging"); },
            get displayName() { return t("Keep deleted messages"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Keep a local copy when a message is deleted."); },
            default: true,
        },
        logEdits: {
            get section() { return t("Logging"); },
            get displayName() { return t("Keep edit history"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Keep earlier versions when a message changes."); },
            default: true,
        },
        logDeletedAttachments: {
            get section() { return t("Logging"); },
            get displayName() { return t("Preserve removed attachments"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Keep attachment details when files are removed."); },
            default: true,
            restartNeeded: true,
        },
        saveMessages: {
            onChange: controls.refreshRestoration,
            get section() { return t("Logging"); },
            get displayName() { return t("Save history locally"); },
            default: true,
            type: OptionType.BOOLEAN,
            get description() { return t("Keep edits and deletions on this device across restarts."); },
        },
        preview: {
            get section() { return t("Appearance"); },
            get displayName() { return t("Preview"); },
            type: OptionType.COMPONENT,
            render(): Equicord.UiNode {
                const { collapseDeleted, deleteStyle, inlineEdits, showEditDiffs } = settings.store;
                const children: Equicord.UiNode[] = [
                    { type: "text", text: t("Alex  ·  2:15 PM"), color: "theme:text-muted", size: 12 },
                    {
                        type: "card", padding: 6, bordered: false,
                        background: deleteStyle === "overlay" ? "theme:deleted" : undefined,
                        children: [{
                            type: "text", text: collapseDeleted ? t("1 deleted message") : t("See you at the library!"),
                            color: deleteStyle === "text" ? "theme:text-danger" : "theme:text-default",
                        }],
                    },
                ];
                if (inlineEdits) children.push({ type: "text", text: t("Meet at three?  (edited)"), color: showEditDiffs ? "theme:text-danger" : "theme:text-muted", size: 13 });
                children.push({ type: "text", text: t("Meet at four?"), color: showEditDiffs ? "theme:text-positive" : "theme:text-default" });
                return { type: "card", children };
            },
        },
        deleteStyle: {
            get section() { return t("Appearance"); },
            get displayName() { return t("Deleted message style"); },
            type: OptionType.SELECT,
            get description() { return t("Choose how deleted messages appear in chat."); },
            default: "text",
            options: [
                { get label() { return t("Colored text"); }, value: "text", default: true },
                { get label() { return t("Background highlight"); }, value: "overlay" },
            ],
            onChange: () => refreshAllLoggedRows(),
        },
        collapseDeleted: {
            get displayName() { return t("Collapse deleted messages"); },
            get section() { return t("Appearance"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Collapse deleted messages until you expand them."); },
            default: false,
            onChange: () => refreshAllLoggedRows(),
        },
        inlineEdits: {
            get section() { return t("Appearance"); },
            get displayName() { return t("Show previous versions in chat"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Show previous versions below edited messages."); },
            default: true,
            onChange: () => refreshAllLoggedRows(),
        },
        showEditDiffs: {
            get section() { return t("Appearance"); },
            get displayName() { return t("Highlight changes"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Show visual differences between edited message versions"); },
            default: false,
            onChange: (value: boolean) => {
                if (!value && settings.store.separatedDiffs) {
                    settings.store.separatedDiffs = false;
                }
                refreshAllLoggedRows();
            },
        },
        separatedDiffs: {
            get section() { return t("Appearance"); },
            get displayName() { return t("Separate additions and removals"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Show additions and removals separately."); },
            default: false,
            onChange: () => refreshAllLoggedRows(),
            disabled() { return !this.store.showEditDiffs; },
        },
        ShowLogsButton: {
            get section() { return t("Appearance"); },
            get displayName() { return t("Show logs in the channel header"); },
            default: true,
            type: OptionType.BOOLEAN,
            get description() { return t("Open the archive from the channel toolbar."); },
            restartNeeded: true,
        },
        ignoreBots: {
            get displayName() { return t("Ignore bots"); },
            get section() { return t("Filters"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Whether to ignore messages by bots"); },
            default: true,
        },
        ignoreWebhooks: {
            get displayName() { return t("Ignore webhooks"); },
            get section() { return t("Filters"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Whether to ignore messages by webhooks"); },
            default: false,
        },
        ignoreSelf: {
            get displayName() { return t("Ignore my messages"); },
            get section() { return t("Filters"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Whether to ignore messages by yourself"); },
            default: false,
        },
        ignoreSelfEdits: {
            get displayName() { return t("Ignore my edits"); },
            get section() { return t("Filters"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Whether to ignore edits by yourself"); },
            default: false,
            disabled() { return this.store.ignoreSelf; },
        },
        ignoreMutedGuilds: {
            get section() { return t("Filters"); },
            get displayName() { return t("Ignore muted servers"); },
            default: false,
            type: OptionType.BOOLEAN,
            get description() { return t("Exceptions in Always log still apply."); },
        },
        ignoreMutedCategories: {
            get displayName() { return t("Ignore muted categories"); },
            get section() { return t("Filters"); },
            default: false,
            type: OptionType.BOOLEAN,
            get description() { return t("Exceptions in Always log still apply."); },
        },
        ignoreMutedChannels: {
            get displayName() { return t("Ignore muted channels"); },
            get section() { return t("Filters"); },
            default: false,
            type: OptionType.BOOLEAN,
            get description() { return t("Exceptions in Always log still apply."); },
        },
        alwaysLogDirectMessages: {
            get displayName() { return t("Always log direct messages"); },
            get section() { return t("Filters"); },
            default: true,
            type: OptionType.BOOLEAN,
            get description() { return t("Always log DMs"); },
        },
        alwaysLogCurrentChannel: {
            get displayName() { return t("Always log the current channel"); },
            get section() { return t("Filters"); },
            default: true,
            type: OptionType.BOOLEAN,
            get description() { return t("Include the selected channel even when muted. Explicit exclusions still apply."); },
        },
        cacheMessagesFromServers: {
            get section() { return t("Filters"); },
            get displayName() { return t("Cache messages from all servers"); },
            default: false,
            type: OptionType.BOOLEAN,
            get description() { return t("Include background channels. This uses more memory and can evict older messages sooner."); },
        },
        exceptions: {
            get section() { return t("Filters"); },
            get displayName() { return t("Logging exceptions"); },
            type: OptionType.COMPONENT,
            render(): Equicord.UiNode {
                return { type: "button", id: "ml-exceptions", label: t("Manage exceptions"), action: "manage" };
            },
            onAction() { openExceptions(); },
        },
        whitelistedIds: {
            get displayName() { return t("Always log"); },
            get section() { return t("Filters"); },
            hidden: true,
            default: "",
            type: OptionType.STRING,
            get description() { return t("Server, channel, or user IDs to always show in message log."); },
        },
        blacklistedIds: {
            get displayName() { return t("Never log"); },
            get section() { return t("Filters"); },
            hidden: true,
            default: "",
            type: OptionType.STRING,
            get description() { return t("Server, channel, or user IDs to never show in message log."); },
        },
        sortNewest: {
            get section() { return t("Message logs"); },
            get displayName() { return t("Newest first"); },
            default: true,
            type: OptionType.BOOLEAN,
            get description() { return t("Show the most recent entries first."); },
        },
        ShowWhereMessageIsFrom: {
            get section() { return t("Message logs"); },
            get displayName() { return t("Show message location"); },
            default: false,
            type: OptionType.BOOLEAN,
            get description() { return t("Show message channel/author name and server name"); },
        },
        messagesToDisplayAtOnceInLogs: {
            get section() { return t("Message logs"); },
            get displayName() { return t("Messages per page"); },
            min: 1,
            default: 100,
            type: OptionType.NUMBER,
            get description() { return t("Choose how many messages to load at a time."); },
        },
        permanentlyRemoveLogByDefault: {
            get section() { return t("Message logs"); },
            get displayName() { return t("Remove permanently by default"); },
            default: false,
            type: OptionType.BOOLEAN,
            get description() { return t("Clearing history in chat also deletes saved versions."); },
        },
        messageLimit: {
            get section() { return t("Storage and retention"); },
            get displayName() { return t("Saved message limit"); },
            min: 0,
            default: 200,
            type: OptionType.NUMBER,
            get description() { return t("Remove the oldest entries first. Set to 0 for no limit."); },
        },
        cacheLimit: {
            get section() { return t("Storage and retention"); },
            get displayName() { return t("In-memory message limit"); },
            min: 0,
            default: 1000,
            type: OptionType.NUMBER,
            get description() { return t("Remove the oldest entries first. Set to 0 for no limit."); },
        },
        timeBasedCleanupMinutes: {
            get section() { return t("Storage and retention"); },
            get displayName() { return t("Server history lifetime (minutes)"); },
            min: 0,
            default: 0,
            type: OptionType.NUMBER,
            get description() { return t("Automatically remove messages from servers that are older than this many minutes. Set to 0 to disable time-based cleanup."); },
        },
        preserveCurrentChannel: {
            get displayName() { return t("Keep the current channel"); },
            get section() { return t("Storage and retention"); },
            default: true,
            type: OptionType.BOOLEAN,
            get description() { return t("When enabled, messages in your currently selected channel are not affected by time-based cleanup."); },
        },
        clearLogsOnRestart: {
            get displayName() { return t("Clear logs on restart"); },
            get section() { return t("Storage and retention"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Clear logs when Discord restarts."); },
            default: false,
            restartNeeded: true,
        },
        saveImages: {
            get section() { return t("Attachments"); },
            get displayName() { return t("Save attachments locally"); },
            type: OptionType.BOOLEAN,
            get description() { return t("Download allowed media from deleted messages to this device."); },
            default: false,
            onChange(value: boolean) { if (!value && accountId()) files("forget-buffer"); },
        },
        bufferRecentMedia: {
            get section() { return t("Attachments"); },
            get displayName() { return t("Buffer recent media"); },
            get description() { return t("Download eligible new media in the active channel before deletion. Hold up to 32 MB in memory and save files only on deletion."); },
            type: OptionType.BOOLEAN,
            default: false,
            onChange(value: boolean) { if (!value && accountId()) files("forget-buffer"); },
            hidden() { return !this.store.saveImages; },
        },
        attachmentSizeLimitInMegabytes: {
            get section() { return t("Attachments"); },
            get displayName() { return t("Maximum file size (MB)"); },
            hidden() { return !this.store.saveImages; },
            min: 1,
            default: 12,
            type: OptionType.NUMBER,
            get description() { return t("Skip attachments larger than this size in MB."); },
        },
        attachmentFileExtensions: {
            get displayName() { return t("Allowed file extensions"); },
            get section() { return t("Attachments"); },
            hidden() { return !this.store.saveImages; },
            default: "png,jpg,jpeg,gif,webp,mp4,webm,mp3,ogg,wav",
            type: OptionType.STRING,
            get description() { return t("Enter the file extensions to save, separated by commas."); },
            onChange(value: string) {
                if (!value) return;
                const exts = value.split(",").map(ext => ext.trim().toLowerCase()).filter(Boolean);
                const invalid = exts.filter(ext => BLOCKED_EXTS.has(ext));
                if (invalid.length > 0) {
                    const cleaned = exts.filter(ext => !BLOCKED_EXTS.has(ext)).join(",");
                    settings.store.attachmentFileExtensions = cleaned;
                    showToast?.(t("Rejected blocked extensions: {0}", invalid.join(", ")), "warning");
                }
            },
        },
        manageMedia: {
            get section() { return t("Attachments"); },
            type: OptionType.COMPONENT,
            get displayName() { return t("Local storage"); },
            render(): Equicord.UiNode {
                return { type: "button", id: "ml-usage", label: t("Check storage usage"), variant: "secondary", action: "usage" };
            },
            onAction() { files("usage"); },
        },
        imageCacheDir: {
            get section() { return t("Attachments"); },
            hidden() { return !this.store.saveImages; },
            type: OptionType.COMPONENT,
            get displayName() { return t("Attachment folder"); },
            get description() { return t("New downloads use the selected location. Existing files stay in the previous folder."); },
            render(): Equicord.UiNode {
                return { type: "button", id: "ml-images", label: t("Choose attachment folder"), variant: "secondary", action: "choose-media" };
            },
            onAction() {
                confirmAction({
                    title: t("Change the attachment folder?"),
                    body: t("New downloads go into an Equicord Attachments subfolder. Existing files stay in the previous folder."),
                    confirmText: t("Choose folder"),
                    onConfirm() { files("choose-media"); },
                });
            },
        },
        openImageCacheFolder: {
            get section() { return t("Attachments"); },
            type: OptionType.COMPONENT,
            get displayName() { return t("Saved attachments"); },
            render(): Equicord.UiNode {
                return { type: "button", id: "ml-folder", label: t("Open attachment folder"), icon: "icons/Folder.svg", variant: "secondary", action: "open" };
            },
            onAction() { files("open"); },
        },
        logsDir: {
            get section() { return t("Data management"); },
            type: OptionType.COMPONENT,
            get displayName() { return t("Archive folder"); },
            get description() { return t("Copies all local accounts’ archives to a new folder. The original stays as a backup."); },
            render(): Equicord.UiNode {
                return { type: "row", gap: 8, children: [
                    { type: "button", id: "ml-choose", label: t("Choose archive folder"), variant: "secondary", action: "choose-logs" },
                    { type: "button", id: "ml-logs", label: t("Open archive folder"), variant: "secondary", action: "logs" },
                ] };
            },
            onAction(action) {
                if (action === "logs") return files("logs");
                confirmAction({
                    title: t("Choose a new archive folder?"),
                    body: t("This copies all local accounts’ archives into an Equicord Logs subfolder. The previous copy stays on disk as a backup."),
                    confirmText: t("Choose folder"),
                    onConfirm() { files("choose-logs"); },
                });
            },
        },
        importLogs: {
            get displayName() { return t("Import Logs"); },
            get section() { return t("Data management"); },
            type: OptionType.COMPONENT,
            get description() { return t("Merge logs from a JSON file into this account’s archive."); },
            render(): Equicord.UiNode {
                return { type: "button", id: "mle-import", label: t("Import Logs"), icon: "icons/Upload.svg", variant: "secondary", action: "import" };
            },
            onAction(action: string) {
                if (action === "import") void handleImportLogs();
            },
        },
        exportLogs: {
            get displayName() { return t("Export Logs"); },
            get section() { return t("Data management"); },
            type: OptionType.COMPONENT,
            get description() { return t("Save this account’s message logs as a JSON file."); },
            render(): Equicord.UiNode {
                return { type: "button", id: "mle-export", label: t("Export Logs"), icon: "icons/Download.svg", variant: "secondary", action: "export" };
            },
            onAction(action: string) {
                if (action === "export") void handleExportLogs();
            },
        },
        hideMessageFromMessageLoggers: {
            get section() { return t("Advanced"); },
            get displayName() { return t("Delete and replace"); },
            default: false,
            type: OptionType.BOOLEAN,
            get description() { return t("Offer a confirmed action on your own messages. Replacing a message cannot erase other people’s copies."); },
        },
        hideMessageFromMessageLoggersDeletedMessage: {
            get section() { return t("Advanced"); },
            get displayName() { return t("Replacement message"); },
            hidden() { return !this.store.hideMessageFromMessageLoggers; },
            default: "[deleted]",
            type: OptionType.STRING,
            get description() { return t("Text sent after your original message is deleted."); },
        },
        clearMedia: {
            get section() { return t("Danger zone"); },
            get displayName() { return t("Attachment cache"); },
            type: OptionType.COMPONENT,
            render(): Equicord.UiNode {
                return { type: "button", id: "ml-purge", label: t("Clear attachment cache"), variant: "danger", action: "clear" };
            },
            onAction() {
                const account = accountId();
                confirmAction({
                    title: t("Clear attachment cache?"),
                    body: t("Permanently remove downloaded attachments for this account from the current folder."),
                    confirmText: t("Clear cache"),
                    onConfirm() { if (account === accountId()) files("clear"); },
                });
            },
        },
        clearLogs: {
            get displayName() { return t("Clear Logs"); },
            get section() { return t("Danger zone"); },
            type: OptionType.COMPONENT,
            get description() { return t("Clear Logs"); },
            render(): Equicord.UiNode {
                return { type: "button", id: "mle-clear", label: t("Clear Logs"), icon: "icons/Trash.svg", variant: "danger", action: "clear" };
            },
            onAction(action: string) {
                if (action === "clear") {
                    const account = accountId();
                    confirmAction({
                        title: t("Clear Message Logs"),
                        body: t("Are you sure you want to permanently clear all {0} logged message(s)?", count()),
                        confirmText: t("Clear Logs"),
                        onConfirm() {
                            if (account !== accountId()) return;
                            clear();
                            showToast?.(t("Cleared message logs."), "success");
                        },
                    });
                }
            },
        },
    });
    return settings;
}
