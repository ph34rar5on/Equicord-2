export const showNotification = equicord.notifications.show.bind(equicord.notifications);
export const openNotificationLog = equicord.notifications.openLog.bind(equicord.notifications);
export const getNotificationLog = equicord.notifications.getLog.bind(equicord.notifications);
export const deleteNotification = equicord.notifications.delete.bind(equicord.notifications);
export const clearNotificationLog = equicord.notifications.clear.bind(equicord.notifications);

export function mutedUntil(entry: Record<string, any>, previous = 0): number {
    if (entry.muted === undefined && entry.mute_config === undefined) return previous;
    if (!(entry.muted ?? previous)) return 0;
    const end = Date.parse(entry.mute_config?.end_time);
    return Number.isNaN(end) ? Infinity : end;
}
