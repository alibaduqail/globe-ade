// The computers and how each connection stands, Globe Connect, and unpair.

import type { NativeBottomTabScreenProps } from '@react-navigation/bottom-tabs/unstable';
import type { CompositeScreenProps } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { Alert, Pressable, ScrollView, StyleSheet, Switch, Text, View } from 'react-native';
import { allowAlerts } from '../android.ts';
import type { ComputerState, ConnectState } from '../client.ts';
import { nextStep, timeLabel, visible } from '../present.ts';
import {
  ICONS,
  accountTrouble,
  canRetry,
  computerNames,
  computerStatus,
  hasUnsent,
  joinText,
} from '../present-connect.ts';
import { usernameLine } from '../present-boards.ts';
import { offers } from '../present-organize.ts';
import { Icon } from '../ui/Icon.tsx';
import { Row, Section } from '../ui/Page.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';
import { AlertsSection } from './Alerts.tsx';
import { RequestSection } from './Approve.tsx';
import type { HomeTabs, Routes } from './routes.ts';

type Props = CompositeScreenProps<
  NativeBottomTabScreenProps<HomeTabs, 'Settings'>,
  NativeStackScreenProps<Routes>
>;

export function SettingsScreen({ navigation }: Props) {
  const { computers, connect, username } = useClient();
  // One paired computer and nothing else has the page to itself.
  const alone = computers.length === 1 && computers[0]!.via === 'pairing';
  return (
    <ScrollView
      contentInsetAdjustmentBehavior="automatic"
      style={styles.screen}
      contentContainerStyle={styles.body}
    >
      <RequestSection />
      <Text accessibilityRole="header" style={styles.heading}>
        {alone ? 'Paired computer' : 'Computers'}
      </Text>
      <View style={styles.computers}>
        {computers.map((computer) => (
          <Computer key={computer.key} computer={computer} alone={alone} />
        ))}
      </View>
      <View style={styles.apart}>
        <ConnectSection connect={connect} open={(page) => navigation.navigate(page)} />
        <AlertsSection connect={connect} join={() => navigation.navigate('Join')} />
        {username || computers.some((one) => offers(one, 'board')) ? (
          <Section>
            <Row
              first
              more
              icon="at"
              label="What agents call you"
              detail={usernameLine(computers, username?.name ?? '')}
              press={() => navigation.navigate('Username')}
            />
          </Section>
        ) : null}
        <Section>
          <Row
            first
            more
            icon="qr-code-outline"
            label="Pair another computer"
            detail="With the code that it shows"
            press={() => navigation.navigate('Pair')}
          />
          <Row
            more
            icon="link-outline"
            label="Open a project by its link"
            detail="Chats, terminal, files and automations over HTTPS"
            press={() => navigation.navigate('Direct')}
          />
        </Section>
      </View>
    </ScrollView>
  );
}

function Computer({ computer, alone }: { computer: ComputerState; alone: boolean }) {
  const state = useClient();
  const { computers, connect } = state;
  const { connection, lastContact, via, localAlerts } = computer;
  const name = computerNames(computers).get(computer.key) ?? visible(computer.name);
  const connected = connection.phase === 'connected';
  const status = computerStatus(computer, connect);
  /** It ended the pairing itself, and only its name is left here. */
  const removed = connection.phase === 'refused' && connection.refusal.code === 'device_removed';
  /** The pairing by code with what may be the same computer. */
  const twin = computers.find((one) => one.key === computer.sameAs);
  const more = [
    connection.phase === 'refused' && nextStep(connection.refusal),
    !connected && lastContact && `Last contact ${timeLabel(lastContact, Date.now())}`,
  ].filter(Boolean);

  function unpair({ key, name }: { key: string; name: string }) {
    if (removed) return void client.unpair(key);
    const unsent = hasUnsent(state, [key], client.draft);
    Alert.alert(
      `Unpair from ${name}?`,
      `This phone forgets the computer and the threads saved here.${
        unsent ? ' Text that you wrote and didn’t send goes too.' : ''
      }`,
      [
        { text: 'Cancel', style: 'cancel' },
        {
          text: 'Unpair',
          style: 'destructive',
          onPress: () =>
            void client.unpair(key).then(({ confirmed }) => {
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

  const leave = via === 'pairing' && (
    <Pressable
      accessibilityRole="button"
      onPress={() => unpair({ key: computer.key, name })}
      style={({ pressed }) => [styles.row, !alone && styles.next, pressed && styles.pressed]}
    >
      <Icon name="unlink" size={20} color={colors.danger} />
      <Text style={[type.label, { color: colors.danger }]}>
        {removed ? 'Remove from this list' : 'Unpair this phone'}
      </Text>
    </Pressable>
  );
  return (
    <View>
      <View style={styles.card}>
        <View accessible style={styles.row}>
          <Icon name={ICONS[computer.kind]} size={20} color={colors.text} />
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
            {alone ? null : (
              <Text style={type.small}>
                {via === 'connect' ? 'Over Globe Connect' : 'Paired by code'}
              </Text>
            )}
          </View>
        </View>
        {canRetry(computer, connect) && !removed ? (
          <Pressable
            accessibilityRole="button"
            onPress={() => client.retry(computer.key)}
            style={({ pressed }) => [styles.row, styles.next, pressed && styles.pressed]}
          >
            <Icon name="refresh" size={20} color={colors.link} />
            <Text style={[type.label, { color: colors.link }]}>Try again</Text>
          </Pressable>
        ) : null}
        {localAlerts ? (
          <>
            <View style={[styles.row, styles.next]}>
              <View style={styles.text}>
                <Text style={type.label}>Approvals and questions</Text>
                <Text style={type.small}>
                  Android keeps a visible connection for alerts from this computer. It uses extra battery.
                </Text>
              </View>
              <Switch
                accessibilityLabel={`Approvals and questions on ${name}`}
                value={localAlerts.attention}
                onValueChange={async (enabled) => {
                  if (enabled && !(await allowAlerts())) return;
                  if (!client.setLocalAlerts(computer.key, localAlerts.id, enabled)) {
                    Alert.alert('Globe', 'This phone couldn’t save the notification setting.');
                  }
                }}
              />
            </View>
            {localAlerts.replies.length ? (
              <Pressable
                accessibilityRole="button"
                style={({ pressed }) => [styles.row, styles.next, pressed && styles.pressed]}
                onPress={() => {
                  if (!client.stopReplyAlerts(computer.key, localAlerts.id)) {
                    Alert.alert('Globe', 'This phone couldn’t save the notification setting.');
                  }
                }}
              >
                <Text style={[type.label, { color: colors.link }]}>
                  Turn off reply alerts ({localAlerts.replies.length})
                </Text>
              </Pressable>
            ) : null}
          </>
        ) : null}
        {alone ? null : leave}
        {twin ? (
          <Row
            icon="copy-outline"
            tone="link"
            label="Unpair the one by code"
            detail={`${name} says that it is also ${visible(twin.name)}, which is paired by code. If so, its threads show twice.`}
            press={() => unpair({ key: twin.key, name: visible(twin.name) })}
          />
        ) : null}
      </View>
      {alone ? (
        <>
          <Text style={styles.foot}>
            A paired phone can read your threads and approve commands on that computer. You can also
            remove this phone in Globe’s settings there.
          </Text>
          <View style={[styles.card, styles.apart]}>{leave}</View>
        </>
      ) : null}
    </View>
  );
}

/** Globe Connect in one card. Its own page has the rest. */
function ConnectSection({
  connect,
  open,
}: {
  connect: ConnectState;
  open: (page: 'Join' | 'Account') => void;
}) {
  switch (connect.phase) {
    case 'unavailable':
      return null;
    case 'signed_out':
      return (
        <Section
          title="Globe Connect"
          foot="Sign in once, and every computer you own shows up here by itself."
        >
          <Row
            first
            more
            icon="log-in-outline"
            label="Sign in"
            detail={connect.notice?.message}
            press={() => open('Join')}
          />
        </Section>
      );
    case 'joining':
      return (
        <Section title="Globe Connect">
          <Row
            first
            more
            icon="log-in-outline"
            label="Go on with signing in"
            detail={joinText(connect).title}
            press={() => open('Join')}
          />
        </Section>
      );
    default: {
      const count = connect.phase === 'joined' ? connect.devices.length : 0;
      return (
        <Section title="Globe Connect">
          <Row
            first
            more
            icon={connect.phase === 'joined' ? 'person-circle-outline' : 'warning-outline'}
            label={visible(connect.who)}
            detail={
              connect.phase === 'joined'
                ? (accountTrouble(connect) ?? `${count} ${count === 1 ? 'device' : 'devices'}`)
                : connect.notice.message
            }
            hint="Your devices, and leaving"
            press={() => open('Account')}
          />
        </Section>
      );
    }
  }
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 16 },
  heading: { ...type.small, fontWeight: '600', paddingHorizontal: 6, paddingBottom: 8 },
  card: { borderRadius: 20, overflow: 'hidden', backgroundColor: colors.raised },
  apart: { marginTop: 24 },
  computers: { gap: 12 },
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
