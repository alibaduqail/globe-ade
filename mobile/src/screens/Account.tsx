// Globe Connect on this phone: who is signed in, the devices that belong
// together, taking one off, and leaving. Also what to do when it stopped.

import type { NavigationProp } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useEffect, useState } from 'react';
import { ActivityIndicator, Alert, ScrollView, StyleSheet, Text } from 'react-native';
import type { ConnectState, DeviceRow } from '../client.ts';
import type { Refusal } from '../connection.ts';
import { visible } from '../present.ts';
import {
  ICONS,
  accountTrouble,
  deviceStatus,
  hasUnsent,
  leaving,
  removal,
} from '../present-connect.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Row, Section } from '../ui/Page.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';
import { RequestSection } from './Approve.tsx';
import type { Routes } from './routes.ts';

export function AccountScreen({ navigation }: NativeStackScreenProps<Routes, 'Account'>) {
  const { connect } = useClient();
  // It was left here, or this phone was removed elsewhere.
  const over = !('who' in connect) || connect.phase === 'joining';
  useEffect(() => {
    if (over && navigation.isFocused() && navigation.canGoBack()) navigation.goBack();
  }, [over, navigation]);
  if (over) return null;
  return (
    <ScrollView
      contentInsetAdjustmentBehavior="automatic"
      style={styles.screen}
      contentContainerStyle={styles.body}
    >
      <AccountBody connect={connect} navigation={navigation} />
    </ScrollView>
  );
}

/** What it was like before this phone forgets it all. */
function leaveQuestion(connect: ConnectState): string {
  const state = client.getState();
  const keys = state.computers.filter((one) => one.via === 'connect').map((one) => one.key);
  return leaving(connect, hasUnsent(state, keys, client.draft));
}

function askToLeave(connect: ConnectState) {
  Alert.alert('Leave Globe Connect?', leaveQuestion(connect), [
    { text: 'Cancel', style: 'cancel' },
    {
      text: 'Leave',
      style: 'destructive',
      onPress: () =>
        void client.connect.leave().then(({ confirmed }) => {
          if (confirmed) return;
          Alert.alert(
            'This phone left',
            'Your other devices may still list it, and it could not tell them. Remove this phone on one of them.',
          );
        }),
    },
  ]);
}

export function AccountBody({
  connect,
  navigation,
}: {
  connect: Extract<ConnectState, { phase: 'joined' | 'cut_off' | 'update_needed' }>;
  navigation: Pick<NavigationProp<Routes>, 'navigate'>;
}) {
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<Refusal | null>(null);
  const trouble = accountTrouble(connect);
  const who = <Row first icon="person-circle-outline" label={visible(connect.who)} detail="Signed in" />;
  const leave = (
    <Row
      icon="log-out-outline"
      tone="danger"
      label="Leave with this phone"
      disabled={busy}
      press={() => askToLeave(connect)}
    />
  );

  if (connect.phase !== 'joined') {
    const again = connect.phase === 'update_needed' || connect.reason !== 'forked';
    return (
      <>
        <Notice text={connect.notice.message} tone="warning" />
        <Text style={styles.text}>
          Until this is settled, this phone reaches no computer over Globe Connect. Computers that
          are paired by code go on.
        </Text>
        <Section>
          {who}
          {again ? (
            <Row icon="refresh" tone="link" label="Try again" press={client.connect.retry} />
          ) : null}
          {connect.phase === 'cut_off' ? (
            <Row
              icon="log-in-outline"
              tone="link"
              label="Join again"
              hint="Signs in and asks another device to approve this phone"
              press={() => navigation.navigate('Join')}
            />
          ) : null}
          {leave}
        </Section>
      </>
    );
  }
  const { devices, entries } = connect;

  async function wait(what: Promise<Refusal | null>) {
    setBusy(true);
    setRefused(null);
    const refusal = await what;
    setBusy(false);
    setRefused(refusal);
  }

  function askToRemove(device: DeviceRow) {
    const state = client.getState();
    const keyOf = (id: string) => state.computers.find((one) => one.device === id)?.key;
    const keys = [device.id, ...device.approved].map(keyOf).filter((key) => key !== undefined);
    const { title, message, also } = removal(
      device,
      devices,
      hasUnsent(state, keys, client.draft),
    );
    const remove = (more: string[]) => () => void wait(client.connect.remove(device.id, more, entries));
    Alert.alert(title, message, [
      { text: 'Cancel', style: 'cancel' },
      {
        text: also.length > 0 ? 'Remove only this one' : 'Remove',
        style: 'destructive',
        onPress: remove([]),
      },
      ...(also.length > 0
        ? [
            {
              text: also.length > 1 ? `Remove all ${also.length + 1}` : 'Remove both',
              style: 'destructive' as const,
              onPress: remove(also),
            },
          ]
        : []),
    ]);
  }

  function askToDelete() {
    Alert.alert(
      'Delete the account?',
      `Every device is signed out and has to join again. ${leaveQuestion(connect)}`,
      [
        { text: 'Cancel', style: 'cancel' },
        {
          text: 'Delete',
          style: 'destructive',
          onPress: () => void wait(client.connect.deleteAccount()),
        },
      ],
    );
  }

  return (
    <>
      {trouble ? (
        <Notice text={trouble} tone="warning">
          <Button label="Try now" tone="quiet" onPress={client.connect.retry} />
        </Notice>
      ) : null}
      {refused ? <Notice text={refused.message} tone="warning" /> : null}
      {busy ? <ActivityIndicator color={colors.muted} /> : null}
      <RequestSection />
      <Section
        title="Your devices"
        foot="Each phone and computer here can read every thread and approve commands on every computer. A server can only be opened. Tap a device to remove it. To add one, sign in to Globe there."
      >
        {devices.map((device, at) => (
          <Row
            key={device.id}
            first={at === 0}
            icon={ICONS[device.kind]}
            label={visible(device.name)}
            detail={deviceStatus(device)}
            hint="Asks whether to remove it"
            disabled={busy || device.removing}
            press={device.self ? undefined : () => askToRemove(device)}
          />
        ))}
      </Section>
      <Section title="Account">
        {who}
        {leave}
        <Row
          icon="trash-outline"
          tone="danger"
          label="Delete the account"
          disabled={busy || trouble !== null}
          press={askToDelete}
        />
      </Section>
    </>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 16, gap: 12 },
  text: { ...type.small, paddingHorizontal: 6 },
});
