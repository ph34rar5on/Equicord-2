import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

interface FolderIcon {
    url: string;
    size: number;
}

const settings = definePluginSettings({
    solidIcon: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Use a solid background on the background of the image",
    },
    folderIcons: {
        type: OptionType.COMPONENT,
        hidden: true,
        description: "folder icon settings",
        default: {} as Record<string, FolderIcon | null>,
        render: () => null,
    },
});

function openImageModal(folderId: string, folderColor = 0): void {
    const current = settings.store.folderIcons[folderId];
    let url = current?.url ?? "";
    let size = 100;
    const body = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "input", id: "cfi-url", value: url, placeholder: "https://example.com/image.png", action: "url" },
            ...(URL.parse(url)?.protocol === "https:" ? [
                {
                    type: "stack" as const, width: 168, height: 168, radius: 56, overflowHidden: true,
                    align: "center" as const, justify: "center" as const,
                    background: `#${folderColor.toString(16).padStart(6, "0")}66`,
                    children: [{ type: "image" as const, src: url, size: 168 * size / 100 }],
                },
                { type: "text" as const, text: "Change the size of the folder icon" },
                { type: "slider" as const, id: "cfi-size", value: size, markers: [25, 200], stickToMarkers: false, action: "size" },
            ] : url ? [{ type: "text" as const, text: "Enter an HTTPS image URL.", color: "danger" }] : []),
        ],
    });
    const modal = openModal({
        title: "Set a New Icon.",
        size: "sm",
        body: body(),
        footer: [
            { label: "Save", action: "save" },
            { label: "Unset", variant: "secondary", action: "unset" },
        ],
        onAction(action, value) {
            if (action === "url") {
                url = value?.trim() ?? "";
                modal.update({ body: body() });
            } else if (action === "size") {
                size = Math.min(200, Math.max(25, Math.round(Number(value) || 100)));
                modal.update({ body: body() });
            } else if (action === "save") {
                if (URL.parse(url)?.protocol !== "https:") return;
                settings.store.folderIcons = { ...settings.store.folderIcons, [folderId]: { url, size } };
                modal.close();
            } else if (action === "unset") {
                if (settings.store.folderIcons[folderId]) {
                    settings.store.folderIcons = { ...settings.store.folderIcons, [folderId]: null };
                }
                modal.close();
            }
        },
    });
}

let removeItem: (() => void) | undefined;

definePlugin({
    name: "CustomFolderIcons",
    description: "Customize folder icons with any png",
    tags: ["Appearance", "Customisation", "Organisation"],
    authors: [Devs.sadan],
    settings,

    start() {
        removeItem = addContextMenuItem("folder-context", {
            id: "custom-folder-icons",
            label: "Change Icon",
            render: ({ folderId }) => folderId ? {} : null,
            onClick({ folderId, folderColor }) {
                if (folderId) openImageModal(folderId, folderColor);
            },
        });
    },

    stop() {
        removeItem?.();
        removeItem = undefined;
    },
});
