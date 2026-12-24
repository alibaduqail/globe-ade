// The paired computer, how the connection stands, and unpair.

import { Alert, ScrollView, StyleSheet, Text, View } from 'react-native';
import { nextStep, timeLabel, visible } from '../present.ts';
import { Button } from '../ui/common.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';

export function SettingsScreen() {
  const { host, connection, lastContact } = useClient();
  const name = visible(host?.name ?? '');
  const status = {
    connected: 'Connected',
    connecting: 'Connecting…',
    waiting: 'Can’t reach it. Trying again.',
    offline: 'This phone is offline',
    stopped: 'Not connected',
    refused: connection.phase === 'refused' ? connection.refusal.message : '',
  }[connection.phase];

  function unpair() {
    Alert.alert(
      `Unpair from ${name}?`,
      'This phone forgets the computer and the threads saved here.',
      [
        { text: 'Cancel', style: 'cancel' },
        {
          text: 'Unpair',
          style: 'destructive',
          onPress: () =>
            void client.unpair().then(({ confirmed }) => {
              if (confirmed) return;
              Alert.alert(
                'Unpaired on this phone only',
                `${name} didn’t confirm it and may still list this phone. Remove it in Globe’s settings on your computer.`,
              );
            }),
        },
      ],
    );
  }

  return (
    <ScrollView
      contentInsetAdjustmentBehavior="automatic"
      style={styles.screen}
      contentContainerStyle={styles.body}
    >
      <View style={styles.card}>
        <Text style={type.small}>Paired computer</Text>
        <Text style={type.title}>{name}</Text>
        <Text
          accessibilityLiveRegion="polite"
          style={[type.body, { color: connection.phase === 'connected' ? colors.ok : colors.warning }]}
        >
          {status}
        </Text>
        {connection.phase === 'refused' && nextStep(connection.refusal) ? (
          <Text style={type.small}>{nextStep(connection.refusal)}</Text>
        ) : null}
        {connection.phase !== 'connected' && lastContact ? (
          <Text style={type.small}>Last contact {timeLabel(lastContact, Date.now())}</Text>
        ) : null}
        {connection.phase === 'connected' || connection.phase === 'connecting' ? null : (
          <Button label="Try again" onPress={client.retry} />
        )}
      </View>
      <Text style={type.small}>
        A paired phone can read your threads and approve commands on that computer. You can also
        remove this phone in Globe’s settings there.
      </Text>
      <Button label="Unpair this phone" tone="danger" onPress={unpair} />
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 16, gap: 16 },
  card: { borderRadius: 16, padding: 16, gap: 6, backgroundColor: colors.raised },
});
