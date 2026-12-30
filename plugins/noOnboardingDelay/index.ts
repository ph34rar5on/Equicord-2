import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "NoOnboardingDelay",
    description: "Skip the three-second welcome screen delay when joining a server.",
    tags: ["Utility", "Servers"],
    authors: [Devs.nekohaxx],
    isVencord: true,
});
