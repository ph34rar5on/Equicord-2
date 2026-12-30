import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const MIN_FPS = 1;
const MIN_RESOLUTION = 3;

interface Preset {
    label: string;
    value: number;
}

const DEFAULT_RESOLUTIONS: Preset[] = [
    { label: "480p", value: 480 },
    { label: "720p", value: 720 },
    { label: "1080p", value: 1080 },
    { label: "1440p", value: 1440 },
    { label: "Source", value: 0 },
];

const DEFAULT_FPSS: Preset[] = [
    { label: "15fps", value: 15 },
    { label: "30fps", value: 30 },
    { label: "60fps", value: 60 },
];

let pendingFpsInput = "";
let pendingResInput = "";

function sortPresets(list: Preset[]): Preset[] {
    return [...list].sort((a, b) => (Number(!a.value) - Number(!b.value)) || (a.value - b.value));
}

function getPresets(isResolution: boolean): Preset[] {
    const raw = isResolution ? settings.store.resolutions : settings.store.fpss;
    return Array.isArray(raw) ? raw : (isResolution ? DEFAULT_RESOLUTIONS : DEFAULT_FPSS);
}

function setPresets(isResolution: boolean, next: Preset[]): void {
    const sorted = sortPresets(next);
    if (isResolution) settings.store.resolutions = sorted;
    else settings.store.fpss = sorted;
}

function parsePreset(value: string) {
    return /^\d+$/.test(value) ? Number(value) : NaN;
}

function renderPresetEditor(isResolution: boolean): Equicord.UiNode {
    const list = getPresets(isResolution);
    const prefix = isResolution ? "res" : "fps";
    const pending = isResolution ? pendingResInput : pendingFpsInput;
    const min = isResolution ? MIN_RESOLUTION : MIN_FPS;
    const suffix = isResolution ? "p" : "fps";

    const parsed = parsePreset(pending);
    const rows: Equicord.UiNode[] = list.map((preset, index) => ({
        type: "row",
        align: "center",
        padding: 8,
        border: true,
        radius: 8,
        gap: 6,
        children: [
            { type: "text", text: preset.label, size: 13, weight: 600 },
            {
                type: "button",
                id: `ls-del-${prefix}-${index}`,
                label: "Delete",
                tooltip: `Remove ${preset.label}`,
                icon: "icons/Trash.svg",
                variant: "danger_secondary",
                size: "small",
                disabled: preset.value === 0,
                action: `del:${index}`,
            },
        ],
    }));

    rows.push({
        type: "row",
        width: 180,
        align: "center",
        padding: 8,
        border: true,
        radius: 8,
        gap: 6,
        children: [
            {
                type: "input",
                id: `ls-input-${prefix}`,
                value: pending,
                placeholder: `Add ${suffix} (>= ${min})`,
                action: "input",
            },
            {
                type: "button",
                id: `ls-add-${prefix}`,
                label: "Add",
                tooltip: `Add custom ${isResolution ? "resolution" : "FPS"} preset`,
                icon: "icons/PlusSmall.svg",
                variant: "primary",
                size: "small",
                disabled: !Number.isSafeInteger(parsed) || parsed < min || parsed > 0xffffffff,
                action: "add",
            },
        ],
    });

    return {
        type: "row",
        wrap: true,
        gap: 8,
        children: rows,
    };
}

function handlePresetAction(isResolution: boolean, action: string, value?: string): void {
    const min = isResolution ? MIN_RESOLUTION : MIN_FPS;
    const suffix = isResolution ? "p" : "fps";

    if (action === "input") {
        if (isResolution) pendingResInput = value ?? "";
        else pendingFpsInput = value ?? "";
        return;
    }

    if (action === "add") {
        const raw = isResolution ? pendingResInput : pendingFpsInput;
        const parsed = parsePreset(raw);
        if (!Number.isSafeInteger(parsed) || parsed < min || parsed > 0xffffffff) {
            showToast?.(`Enter a whole number between ${min} and 4294967295.`, "warning");
            return;
        }
        const list = getPresets(isResolution);
        setPresets(isResolution, [...list, { label: `${parsed}${suffix}`, value: parsed }]);
        return;
    }

    if (action.startsWith("del:")) {
        const target = Number(action.slice(4));
        const list = getPresets(isResolution);
        if (list[target]?.value > 0) {
            setPresets(isResolution, list.filter((_, i) => i !== target));
        }
    }
}

const settings = definePluginSettings({
    maxFPS: {
        description: "Max FPS for the range slider",
        default: 120,
        type: OptionType.NUMBER,
        isValid: (value: number) => value >= MIN_FPS,
    },
    fpsComponent: {
        type: OptionType.COMPONENT,
        description: "FPS presets",
        render: () => renderPresetEditor(false),
        onAction: (action, value) => handlePresetAction(false, action, value),
    },
    maxResolution: {
        description: "Max Resolution for the range slider",
        default: 1080,
        type: OptionType.NUMBER,
        isValid: (value: number): boolean | string => {
            if (value < MIN_RESOLUTION) return `Max resolution cannot be lower than ${MIN_RESOLUTION}`;
            if (value % (settings.store.roundResolution ? 10 : 1) !== 0) return "Max resolution must end with 0 if Round Resolution is on";
            return true;
        },
    },
    resolutionComponent: {
        type: OptionType.COMPONENT,
        description: "Resolution presets",
        render: () => renderPresetEditor(true),
        onAction: (action, value) => handlePresetAction(true, action, value),
    },
    roundResolution: {
        description: "Round resolution to the nearest 10p",
        default: false,
        type: OptionType.BOOLEAN,
    },
    resolutions: {
        type: OptionType.CUSTOM,
        description: "",
        hidden: true,
        default: DEFAULT_RESOLUTIONS,
    },
    fpss: {
        type: OptionType.CUSTOM,
        description: "",
        hidden: true,
        default: DEFAULT_FPSS,
    },
});

definePlugin({
    name: "LimitlessScreenshare",
    description: "Manage screenshare resolution and FPS presets.",
    tags: ["Utility", "Voice"],
    authors: [EquicordDevs.KawaiianPizza],
    settings,
    stop() {
        pendingFpsInput = "";
        pendingResInput = "";
    },
});
