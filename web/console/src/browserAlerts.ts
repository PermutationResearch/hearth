const ALERTS_KEY = "hearth.alerts";
let transientAlerts: boolean | null = null;

/** Whether this browser should show notifications as they arrive. */
export function alertsOn(): boolean {
  let enabled: boolean;
  try { enabled = transientAlerts ?? (localStorage.getItem(ALERTS_KEY) === "on"); }
  catch { enabled = transientAlerts === true; }
  return enabled && typeof Notification !== "undefined" && Notification.permission === "granted";
}

/** Keep the preference in memory if the browser refuses persistence. */
export function setAlertsOn(enabled: boolean): void {
  try {
    localStorage.setItem(ALERTS_KEY, enabled ? "on" : "off");
    transientAlerts = null;
  } catch {
    transientAlerts = enabled;
  }
}
