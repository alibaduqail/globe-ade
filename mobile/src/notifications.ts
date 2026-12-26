// What Globe asks of iOS for alerts. Only `platform.ts` and the tap on an alert
// use it, and only on an iPhone. It never talks to Expo's own push service.

import * as Application from 'expo-application';
import * as Notifications from 'expo-notifications';
import * as SecureStore from 'expo-secure-store';
import type { AlertsPhone } from './connect/alerts.ts';
import { readPlace, type AlertPlace } from './alert-place.ts';

/** The extension reads this item, and nothing else of the app. See `plugins/alerts/`. */
const KEYS = 'globe.alerts';
const shared: SecureStore.SecureStoreOptions = {
  keychainService: 'alerts',
  accessGroup: `group.${Application.applicationId}.alerts`,
  // Alerts also come while the phone is locked.
  keychainAccessible: SecureStore.AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY,
};

// Without a handler, iOS shows nothing while Globe is on screen.
Notifications.setNotificationHandler({
  handleNotification: async ({ request }) => ({
    shouldShowBanner: true,
    shouldShowList: true,
    shouldPlaySound: request.content.sound !== null,
    shouldSetBadge: false,
  }),
});

export const alertsPhone: AlertsPhone = {
  async allowed(ask) {
    const now = await Notifications.getPermissionsAsync();
    if (now.granted || !ask || !now.canAskAgain) return now.granted;
    const ios = { allowAlert: true, allowSound: true, allowBadge: false };
    return (await Notifications.requestPermissionsAsync({ ios })).granted;
  },
  async address() {
    const { data } = await Notifications.getDevicePushTokenAsync();
    // It is `null` in the simulator, and in an app from the App Store.
    const environment = await Application.getIosPushNotificationServiceEnvironmentAsync();
    return { token: String(data), sandbox: environment ? environment === 'development' : __DEV__ };
  },
  // Emptied and not deleted, because deleting ends later and could take the next one with it.
  keep: (keys) => SecureStore.setItem(KEYS, keys ?? '', shared),
};

/** Calls `open` for each alert that the person taps, also the one that started Globe. */
export function onAlertTap(open: (place: AlertPlace) => void): () => void {
  let last = '';
  function tapped(response: Notifications.NotificationResponse | null) {
    if (!response) return;
    const { identifier, trigger } = response.notification.request;
    Notifications.clearLastNotificationResponse();
    if (identifier === last) return;
    last = identifier;
    const payload = trigger && 'payload' in trigger ? trigger.payload : null;
    const place = readPlace(payload?.globe);
    if (place) open(place);
  }
  const listener = Notifications.addNotificationResponseReceivedListener(tapped);
  tapped(Notifications.getLastNotificationResponse());
  return () => listener.remove();
}
