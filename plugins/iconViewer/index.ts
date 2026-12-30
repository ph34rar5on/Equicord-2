import { colorTokens } from "@api/Styles";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

let search = "";

definePlugin({
    name: "IconViewer",
    description: "Adds a new tab to settings to preview all icons.",
    tags: ["Developers"],
    authors: [Devs.iamme],
    settingsAboutComponent() {
        return {
            type: "stack", gap: 6, children: [
                { type: "heading", title: "Features" },
                { type: "text", text: "Preview icons in different sizes and colors, then copy their names, paths or plugin code." },
                { type: "heading", title: "Special thanks" },
                { type: "text", text: "krystalskullofficial._.\ndavr1\nsuffocate" },
            ],
        };
    },
    toolboxActions: {
        "Open Icons Tab": () => equicord.openSettingsTab(),
    },
    settingsTab: {
        render() {
            const icons = equicord.iconNames();
            const query = search.toLowerCase().trim();
            const words = query.split(/\s+/);
            const matches = icons.filter(icon => {
                const name = icon.replace(/^icons\//, "").replace(/\.svg$/, "");
                const parts = name.replace(/([A-Z][a-z]*)/g, " $1").toLowerCase().split(" ");
                return name.toLowerCase().includes(query) || words.every(word => parts.includes(word));
            });
            return {
                type: "stack", gap: 16, children: [
                    { type: "input", id: "icon-search", placeholder: "Search " + icons.length + " icons...", value: search, action: "search" },
                    { type: "icon_grid", icons: matches },
                ],
            };
        },
        onAction(action, value) {
            if (action === "search") search = value ?? "";
            else if (equicord.iconNames().includes(action)) {
                const name = action.replace(/^icons\//, "").replace(/\.svg$/, "");
                const tokens = colorTokens().map(token => "theme:" + token);
                const colors = ["default", "muted", "brand", "positive", "danger", "warning", "surface", "active", "link", ...tokens];
                let color = colors[0];
                let filter = "";
                function body(): Equicord.UiNode {
                    const matches = colors.filter(key => key.replace(/^theme:/, "").includes(filter.toLowerCase().replace(/[ _]/g, "-")));
                    if (!matches.includes(color)) matches.unshift(color);
                    return {
                        type: "stack", gap: 16, children: [
                            {
                                type: "row", gap: 12, align: "center", justify: "center",
                                children: [64, 12, 16, 20, 24, 32].map(size => ({ type: "icon", icon: action, size, color })),
                            },
                            {
                                type: "select", id: "icon-palette", value: color, action: "color",
                                options: matches.map(value => ({ label: value.replace(/^theme:/, "--"), value })),
                            },
                            {
                                type: "row", gap: 8, align: "center", children: [
                                    { type: "button", id: "prev", label: "Previous", action: "prev" },
                                    { type: "color", id: "preview-color", value: color, action: "color" },
                                    { type: "button", id: "next", label: "Next", action: "next" },
                                    { type: "button", id: "copy-code", label: "Copy Code", action: "copy-code" },
                                ],
                            },
                            ...tokens.length ? [{ type: "input" as const, id: "color-search", value: filter, placeholder: "Search colors", action: "filter" }] : [],
                        ],
                    };
                }
                const modal = openModal({
                    title: name,
                    size: "md",
                    body: body(),
                    footer: [
                        { label: "Copy Name", action: "copy-name" },
                        { label: "Copy Path", action: "copy-path" },
                        { label: "Copy Color", action: "copy-color" },
                    ],
                    onAction(key, value) {
                        if (key === "filter") filter = value ?? "";
                        else if (key === "color") color = value ?? "";
                        else if (key === "prev" || key === "next") {
                            const index = colors.indexOf(color);
                            color = key === "next" ? colors[(index + 1) % colors.length] : colors[index > 0 ? index - 1 : colors.length - 1];
                        } else {
                            let text: string;
                            if (key === "copy-name") text = name;
                            else if (key === "copy-path") text = action;
                            else if (key === "copy-color") text = color.startsWith("theme:") ? `var(--${color.slice(6)})` : color;
                            else if (key === "copy-code") {
                                text = `const icon: Equicord.UiNode = { type: "icon", icon: ${JSON.stringify(action)}, size: 16, color: ${JSON.stringify(color)} };`;
                            } else return;
                            if (text && copyToClipboard?.(text)) showToast?.("Copied", "success");
                            return;
                        }
                        modal.update({ body: body() });
                    },
                });
            }
        },
    },
});
