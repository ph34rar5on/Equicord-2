import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    shownEmojis: {
        description: "The types of emojis to show in the autocomplete menu.",
        type: OptionType.SELECT,
        default: "onlyUnicode",
        options: [
            { label: "Only unicode emojis", value: "onlyUnicode", default: true },
            { label: "Unicode emojis and server emojis from current server", value: "currentServer" },
            { label: "Unicode emojis and all server emojis (Discord default)", value: "all" },
        ],
    },
});

definePlugin({
    name: "NoServerEmojis",
    description: "Do not show server emojis in the autocomplete menu.",
    authors: [Devs.UlyssesZhan],
    isVencord: true,
    tags: ["Emotes", "Servers"],
    settings,
});
