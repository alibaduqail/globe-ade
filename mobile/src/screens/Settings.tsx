// The paired computer, how the connection stands, and unpair.

import { Alert, Pressable, ScrollView, StyleSheet, Switch, Text, View } from 'react-native';
import { android, allowAlerts } from '../android.ts';
import { nextStep, timeLabel, visible } from '../present.ts';
import { Icon } from '../ui/Icon.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';

export function SettingsScreen() {
  const { host, connection, lastContact, alerts } = useClient();
  const name = visible(host?.name ?? '');
  const connected = connection.phase === 'connected';
  const status = {
    connected: 'Connected',
    connecting: 'Connecting…',
    waiting: 'Can’t reach it. Trying again.',
    offline: 'This phone is offline',
    stopped: 'Not connected',
    refused: connection.phase === 'refused' ? connection.refusal.message : '',
  }[connection.phase];
  const more = [
    connection.phase === 'refused' && nextStep(connection.refusal),
    !connected && lastContact && `Last contact ${timeLabel(lastContact, Date.now())}`,
  ].filter(Boolean);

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
      <Text accessibilityRole="header" style={styles.heading}>
        Paired computer
      </Text>
      <View style={styles.card}>
        <View accessible style={styles.row}>
          <Icon name="laptop-outline" size={20} color={colors.text} />
          <View style={styles.text}>
            <Text style={type.label}>{name}</Text>
            <Text
              accessibilityLiveRegion="polite"
              style={[type.small, { color: connected ? colors.ok : colors.warning }]}
            >
              {status}
            </Text>
            {more.map((line) => (
              <Text key={String(line)} style={type.small}>
                {line}
              </Text>
            ))}
          </View>
        </View>
        {connected || connection.phase === 'connecting' ? null : (
          <Pressable
            accessibilityRole="button"
            onPress={client.retry}
            style={({ pressed }) => [styles.row, styles.next, pressed && styles.pressed]}
          >
            <Icon name="refresh" size={20} color={colors.link} />
            <Text style={[type.label, { color: colors.link }]}>Try again</Text>
          </Pressable>
        )}
      </View>
      <Text style={styles.foot}>
        A paired phone can read your threads and approve commands on that computer. You can also
        remove this phone in Globe’s settings there.
      </Text>
      {android ? (
        <>
          <Text accessibilityRole="header" style={[styles.heading, styles.apart]}>
            Android notifications
          </Text>
          <View style={styles.card}>
            <View style={styles.row}>
              <Text style={[type.label, styles.text]}>Approvals and questions</Text>
              <Switch
                accessibilityLabel="Approvals and questions"
                value={alerts.attention}
                onValueChange={async (enabled) => {
                  if (!enabled || (await allowAlerts())) client.setAlerts(enabled);
                }}
              />
            </View>
            {alerts.replies.length ? (
              <Pressable
                style={[styles.row, styles.next]}
                accessibilityRole="button"
                onPress={client.stopReplyAlerts}
              >
                <Text style={[type.label, { color: colors.link }]}>
                  Turn off reply alerts ({alerts.replies.length})
                </Text>
              </Pressable>
            ) : null}
          </View>
          <Text style={styles.foot}>
            Turn on reply alerts in a thread’s menu. Either setting keeps a visible connection
            to your computer in the background and uses extra battery. Alerts stop when you quit Globe.
          </Text>
        </>
      ) : null}
      <View style={[styles.card, styles.apart]}>
        <Pressable
          accessibilityRole="button"
          onPress={unpair}
          style={({ pressed }) => [styles.row, pressed && styles.pressed]}
        >
          <Icon name="unlink" size={20} color={colors.danger} />
          <Text style={[type.label, { color: colors.danger }]}>Unpair this phone</Text>
        </Pressable>
      </View>
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 16 },
  heading: { ...type.small, fontWeight: '600', paddingHorizontal: 6, paddingBottom: 8 },
  card: { borderRadius: 20, overflow: 'hidden', backgroundColor: colors.raised },
  apart: { marginTop: 24 },
  row: {
    minHeight: 50,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 12,
    paddingHorizontal: 16,
    paddingVertical: 12,
  },
  next: { borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.line },
  pressed: { backgroundColor: colors.chosen },
  text: { flex: 1, gap: 2 },
  foot: { ...type.small, paddingHorizontal: 6, paddingTop: 10 },
});
