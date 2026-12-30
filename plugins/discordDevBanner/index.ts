import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import { getDebugInfo, setDevBanner } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_FMT = "{equicordIcon} Equicord {equicordVersion} ({equicordHash})";

let formatError: string | null = null;
let active = false;

function formatBanner(template: string): string {
    const info = getDebugInfo?.();
    const shortHash = info?.gitHash ? info.gitHash.slice(0, 9) : "unknown";
    const channel = info?.buildChannel || "Phoenix";
    return template
        .replace(/\{buildChannel\}/g, channel === "ptb" ? "PTB" : channel[0].toUpperCase() + channel.slice(1))
        .replace(/\{buildNumber\}/g, info?.clientVersion?.split(".").pop() || "Unknown")
        .replace(/\{buildHash\}/g, info?.buildId?.split("-")[0].slice(0, 9) || "Unknown")
        .replace(/\{equicordName\}/g, "Equicord")
        .replace(/\{equicordVersion\}/g, info?.equicordVersion || "dev")
        .replace(/\{equicordHash\}/g, shortHash)
        .replace(/\{equicordPlatform\}/g, info?.debugBuild ? "Dev Build" : "Standalone")
        .replace(/\{clientName\}/g, "Discord Phoenix")
        .replace(/\{clientVersion\}/g, `v${info?.clientVersion ?? "0.0.0"}`)
        .replace(/\{equibopHash\}/g, "Not Supported")
        .replace(/\{equibopPlatform\}/g, "vStandalone")
        .replace(/\{electronVersion\}/g, "N/A (GPUI)")
        .replace(/\{chromiumVersion\}/g, "N/A (GPUI)")
        .replace(/\\n|\{newline\}/g, "\n");
}

const settingVariables = [
    "Discord Variables:",
    "{discordIcon} - Discord icon",
    "{devbannerIcon} - Dev banner icon",
    "{buildChannel} - Discord build channel (e.g. Stable)",
    "{buildNumber} - Discord build number (e.g. 123456)",
    "{buildHash} - Phoenix build ID",
    "",
    "Equicord Variables:",
    "{equicordIcon} - Equicord icon",
    "{equicordName} - Equicord name",
    "{equicordVersion} - Version of Equicord (e.g. 1.0.0)",
    "{equicordHash} - Equicord build hash (e.g. 123456789)",
    "{equicordPlatform} - Platform Equicord is running on (e.g. Dev Build)",
    "",
    "Equibop Specific Variables:",
    "{equibopHash} - Equibop build hash (e.g. 123456789)",
    "{equibopPlatform} - Platform Equibop is running on (e.g. Dev Build)",
    "",
    "Client Variables:",
    "{clientIcon} - Desktop icon",
    "{clientName} - The name of your current client",
    "{clientVersion} - Version of your client (e.g. 1.0.0)",
    "",
    "Electron Variables:",
    "{electronIcon} - Electron icon",
    "{electronVersion} - Electron runtime version (e.g. 25.0.0)",
    "",
    "Chromium Variables:",
    "{chromiumIcon} - Chromium icon",
    "{chromiumVersion} - Chromium engine version (e.g. 125.0.0.0)",
    "",
    "Miscellaneous Variables:",
    "{newline} or \\n - Newline character",
    "",
];

const settings = definePluginSettings({
    format: {
        type: OptionType.COMPONENT,
        default: DEFAULT_FMT as string,
        render(): Equicord.UiNode {
            const current = settings.store.format;
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "text",
                        text: `The format for the Discord Dev Banner. You can use the following variables:\n\n${settingVariables.join("\n")}`,
                        color: "muted",
                    },
                    { type: "text", text: "Preview:", color: "muted" },
                    ...formatBanner(current).split("\n").map((line): Equicord.UiNode => ({
                        type: "row",
                        gap: 5,
                        align: "center",
                        wrap: true,
                        children: line.split(/\{(discord|devbanner|equicord|client|electron|chromium)Icon\}/)
                            .flatMap((part, index): Equicord.UiNode[] => {
                                if (index % 2) return [{ type: "icon", icon: `equicord/devbanner/${part}.svg`, size: 14 }];
                                return part.trim() ? [{ type: "text", text: part.trim(), weight: 600 }] : [];
                            }),
                    })),
                    {
                        type: "input",
                        id: "dev-banner-fmt",
                        value: current,
                        multiline: true,
                        placeholder: "{buildChannel} {buildNumber} ({buildHash}) | {equicordName} {equicordVersion} ({equicordHash})",
                        action: "set-format",
                    },
                    ...(formatError
                        ? [{ type: "text" as const, text: formatError, color: "danger" }]
                        : []),
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action !== "set-format" || typeof value !== "string") return;
            if (!value.trim()) {
                formatError = "Format cannot be empty.";
                return;
            }
            formatError = null;
            settings.store.format = value;
            if (active) showBanner();
        },
    },
});

function showBanner() {
    active = true;
    setDevBanner?.(formatBanner(settings.store.format));
}

definePlugin({
    name: "DiscordDevBanner",
    description: "Shows Discord and Equicord build information above the user panel.",
    tags: ["Appearance", "Console", "Developers"],
    authors: [EquicordDevs.KrystalSkull, Devs.thororen],
    settings,

    start: showBanner,
    stop() {
        active = false;
        setDevBanner?.(null);
        formatError = null;
    },
});
