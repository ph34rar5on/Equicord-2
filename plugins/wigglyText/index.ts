import { refreshMessageAccessories } from "@api/MessageAccessories";
import { definePluginSettings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const examples = ["<~left and right~>", "^~up and down~^", ")~in a circle~("];

const settings = definePluginSettings({
    examples: {
        type: OptionType.COMPONENT,
        description: "Examples",
        render: () => ({
            type: "stack", gap: 6,
            children: examples.map((label, i): Equicord.UiNode => ({
                type: "button", id: `wiggle-${i}`, label, action: label, icon: "icons/Copy.svg", tooltip: "Copy",
            })),
        }),
        onAction(action) {
            if (examples.includes(action)) copyToClipboard?.(action);
        },
    },
    intensity: {
        type: OptionType.SLIDER,
        description: "Animation intensity in px",
        markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        default: 4,
        onChange() {
            refreshMessageAccessories();
        },
    },
});

definePlugin({
    name: "WigglyText",
    description: "Adds a new markdown formatting that makes text wiggly.",
    tags: ["Appearance", "Customisation", "Fun"],
    authors: [EquicordDevs.nexpid],
    settings,

    start() {
        refreshMessageAccessories();
    },

    stop() {
        refreshMessageAccessories();
    },
});
