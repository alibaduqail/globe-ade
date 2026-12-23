// One plain screen that shows the connection, so that the app starts. The real
// screens use `client` from `src/client.ts`.

import { useSyncExternalStore } from 'react';
import { StyleSheet, Text, View, useColorScheme } from 'react-native';
import type { ClientState } from './src/client.ts';
import { createPhoneClient } from './src/platform.ts';

const client = createPhoneClient();

function describe({ host, connection }: ClientState): string {
  if (connection.phase === 'refused') return connection.refusal.message;
  if (!host) return connection.phase === 'connecting' ? 'Pairing…' : 'Not paired';
  switch (connection.phase) {
    case 'connected':
      return `Connected to ${host.name}`;
    case 'connecting':
      return `Connecting to ${host.name}…`;
    case 'offline':
      return 'Offline';
    case 'waiting':
      return `Can't reach ${host.name}. Trying again.`;
    case 'stopped':
      return 'Not connected';
  }
}

export default function App() {
  const state = useSyncExternalStore(client.subscribe, client.getState);
  const color = useColorScheme() === 'dark' ? '#e8eeee' : '#101819';
  const backgroundColor = useColorScheme() === 'dark' ? '#101819' : '#ffffff';
  return (
    <View style={[styles.screen, { backgroundColor }]}>
      <Text accessibilityRole="header" style={[styles.title, { color }]}>
        Globe
      </Text>
      <Text accessibilityLiveRegion="polite" style={[styles.status, { color }]}>
        {describe(state)}
      </Text>
    </View>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24, gap: 8 },
  title: { fontSize: 28, fontWeight: '600' },
  status: { fontSize: 17, textAlign: 'center' },
});
