// Optional so iOS and Expo Go can still open the same screens.
import { requireOptionalNativeModule } from 'expo';
import { Alert, PermissionsAndroid, Platform } from 'react-native';
import type { AlertSink } from './alerts.ts';
import type { Incoming, WatchService } from './android-watch.ts';

type Events = {
  incoming: (input: Incoming) => void;
  timer: (event: { id: number }) => void;
};

type GlobeAndroid = AlertSink & WatchService & {
  addListener<K extends keyof Events>(event: K, receive: Events[K]): { remove(): void };
  initial(): Incoming | null;
  schedule(id: number, ms: number): void;
  cancel(id: number): void;
};

export const android =
  Platform.OS === 'android' ? requireOptionalNativeModule<GlobeAndroid>('GlobeAndroid') : null;

export async function allowAlerts() {
  if (!android) return false;
  try {
    if (Platform.OS === 'android' && Platform.Version >= 33) {
      await PermissionsAndroid.request(PermissionsAndroid.PERMISSIONS.POST_NOTIFICATIONS);
    }
    if (android.allowed()) return true;
  } catch {}
  Alert.alert('Notifications are off', 'Allow notifications in Android settings to receive Globe alerts.');
  return false;
}
