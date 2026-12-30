import { PresenceStore, UserStore } from "@api/Stores";

export function getApplicationId(activityName: string, tagging: string): string | null {
    if (tagging === "never") return null;

    const me = UserStore.getCurrentUser();
    const presenceActivities = me?.id ? PresenceStore.getPresence(String(me.id))?.activities : undefined;
    const rawActivities: any[] = Array.isArray(presenceActivities) && presenceActivities.length
        ? presenceActivities
        : (PresenceStore.getStatus()?.activities ?? []);

    const validActivities = rawActivities.filter(
        activity => activity?.type === 0 && /^[1-9]\d*$/.test(String(activity.application_id)),
    );
    if (!validActivities.length) return null;

    const words = activityName.split(" ");
    const match = validActivities.find(({ name }) => typeof name === "string"
        && (name.startsWith(words[0]) || name.endsWith(words[words.length - 1])));
    if (match) return String(match.application_id);
    return tagging === "always" ? String(validActivities[0].application_id) : null;
}
