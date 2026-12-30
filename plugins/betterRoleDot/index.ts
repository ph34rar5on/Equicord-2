import { definePluginSettings } from "@api/Settings";
import { GuildStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    bothStyles: {
        type: OptionType.BOOLEAN,
        description: "Show both role dot and coloured names",
        restartNeeded: true,
        default: false,
    },
    copyRoleColorInProfilePopout: {
        type: OptionType.BOOLEAN,
        description: "Allow click on role dot in profile popout to copy role color",
        restartNeeded: true,
        default: false,
    },
});

interface Role {
    id: string;
    color?: number;
    colors?: { primary_color?: number; };
}

definePlugin({
    name: "BetterRoleDot",
    description: "Copy role colour on RoleDot (accessibility setting) click. Also allows using both RoleDot and coloured names simultaneously",
    tags: ["Roles", "Appearance"],
    authors: [Devs.Ven, Devs.AutumnVN],
    isVencord: true,
    settings,

    gateway: {
        "equicord:role-dot-click"({ guildId, roleId, color }: { guildId?: string; roleId?: string; color?: string; }) {
            if (guildId && roleId) {
                if (!settings.store.bothStyles && !settings.store.copyRoleColorInProfilePopout) return;
                const role = GuildStore.getGuild(guildId)?.roles?.find((r: Role) => r.id === roleId);
                const rgb = role?.colors?.primary_color || role?.color;
                if (!Number.isInteger(rgb) || !(rgb > 0 && rgb <= 0xffffff)) return;
                color = "#" + rgb.toString(16).padStart(6, "0");
            }
            if (color && /^#[0-9a-f]{6}$/i.test(color) && copyToClipboard?.(color)) showToast?.("Copied " + color, "success");
        },
    },
});
