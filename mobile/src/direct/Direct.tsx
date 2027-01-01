// One project over its own HTTPS address: pairing with a link, and then the
// threads of that project. It works without a paired computer or an account.

import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useCallback, useEffect, useRef, useState } from 'react';
import { ActivityIndicator, Alert, FlatList, Pressable, StyleSheet, Switch, Text, TextInput, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { ago, timeLabel, visible } from '../present.ts';
import type { Routes } from '../screens/routes.ts';
import { Button, FindField, Notice } from '../ui/common.tsx';
import { Page } from '../ui/Page.tsx';
import { useMinute } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';
import { CHOICES, granted, OPERATE, requested } from './access.ts';
import { NewThread } from './NewThread.tsx';
import { direct, useDirect } from './platform.ts';
import { ordered, statusLabel, type Row } from './projection.ts';
import { parseLink, type Host } from './session.ts';

type Props = NativeStackScreenProps<Routes, 'Direct'> & {
  /** A pairing link that opened the app, until this page takes it. */
  link: string | null;
  onLinkUsed: () => void;
};

export function DirectScreen({ navigation, link, onLinkUsed }: Props) {
  const { host, grant } = useDirect();
  /** The session whose new thread is being written, if that page is up. */
  const [writing, setWriting] = useState<string | null>(null);
  const mayStart = grant?.permissions.includes(OPERATE) ?? false;
  const close = useCallback(() => setWriting(null), []);
  const open = useCallback(
    (thread: string) => {
      setWriting(null);
      navigation.navigate('DirectThread', { thread });
    },
    [navigation],
  );
  const start = () => {
    // A thread that started while this page was away is already in the list.
    direct.launch.opened();
    setWriting(grant!.sessionId);
  };
  // The connection lasts as long as this page is somewhere under the screen.
  useEffect(() => direct.hold(), []);
  useEffect(() => {
    if (!link || !host) return;
    onLinkUsed();
    Alert.alert('Globe', 'This phone already has a project open. Disconnect it before you use another link.');
  }, [link, host, onLinkUsed]);
  if (!host) return <Pairing link={link} onLinkUsed={onLinkUsed} />;
  if (mayStart && writing === grant!.sessionId) {
    return (
      <NewThread close={close} open={open}>
        <DirectStrip />
      </NewThread>
    );
  }
  return <Threads open={open} start={mayStart ? start : null} />;
}

type Step =
  | { name: 'form' }
  | { name: 'wait'; text: string }
  | { name: 'confirm'; host: Host; code: string };

function Pairing({ link, onLinkUsed }: Pick<Props, 'link' | 'onLinkUsed'>) {
  const { message } = useDirect();
  const [typed, setTyped] = useState('');
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [step, setStep] = useState<Step>({ name: 'form' });
  const [problem, setProblem] = useState('');
  /** Only the latest attempt may move the page on. */
  const attempt = useRef(0);

  useEffect(() => {
    if (!link) return;
    onLinkUsed();
    attempt.current += 1;
    direct.cancelPairing();
    setTyped(link);
    setProblem('');
    setStep({ name: 'form' });
  }, [link, onLinkUsed]);
  useEffect(
    () => () => {
      attempt.current += 1;
      direct.cancelPairing();
    },
    [],
  );

  async function look() {
    const found = parseLink(typed, __DEV__);
    if (!found) return setProblem('Paste the whole pairing link. It starts with https and ends with a long code.');
    const mine = ++attempt.current;
    setProblem('');
    setStep({ name: 'wait', text: 'Looking for the computer…' });
    const host = await direct.look(found.origin);
    if (mine !== attempt.current) return;
    if ('problem' in host) {
      setProblem(host.problem);
      setStep({ name: 'form' });
    } else setStep({ name: 'confirm', host, code: found.code });
  }

  async function pair({ host, code }: { host: Host; code: string }) {
    const mine = ++attempt.current;
    setStep({ name: 'wait', text: 'Pairing…' });
    const failed = await direct.pair(host, code, requested(chosen));
    if (mine !== attempt.current) return;
    // The code is used up now, or no good.
    setTyped('');
    setProblem(failed ?? '');
    setStep({ name: 'form' });
  }

  function cancel() {
    attempt.current += 1;
    direct.cancelPairing();
    setStep({ name: 'form' });
  }

  if (step.name === 'wait') {
    return (
      <Page title={step.text}>
        <ActivityIndicator color={colors.text} />
        <Button label="Cancel" onPress={cancel} />
      </Page>
    );
  }
  if (step.name === 'confirm') {
    return (
      <Page title="Is this your computer?">
        <View style={styles.card}>
          <Text style={type.label}>{visible(step.host.label)}</Text>
          <Text selectable style={type.small}>{step.host.origin}</Text>
        </View>
        <Text style={type.body}>This phone will ask for: {granted(requested(chosen))}.</Text>
        <Text style={type.small}>
          You get no more than what the link allows. Access lasts up to a day, and you can end it
          earlier in Globe on the computer.
        </Text>
        <Button label="Pair" tone="primary" onPress={() => void pair(step)} />
        <Button label="Cancel" onPress={cancel} />
      </Page>
    );
  }
  return (
    <Page title="Open a project by its link">
      {problem || message ? <Notice text={problem || message} tone="warning" /> : null}
      <Text style={type.body}>
        Share the project in Globe on your computer over HTTPS, then copy its pairing link here. Each
        link works once.
      </Text>
      <TextInput
        accessibilityLabel="Pairing link"
        placeholder="https://computer.example/pair#token=…"
        placeholderTextColor={colors.muted}
        value={typed}
        onChangeText={setTyped}
        autoCapitalize="none"
        autoCorrect={false}
        autoComplete="off"
        // It holds a code that anyone could use.
        secureTextEntry
        keyboardAppearance="dark"
        selectionColor={colors.link}
        returnKeyType="go"
        onSubmitEditing={() => void look()}
        style={styles.input}
      />
      <Text accessibilityRole="header" style={type.label}>What this phone may do</Text>
      <Text style={type.small}>It can always read the chats of the project.</Text>
      <View style={styles.card}>
        {CHOICES.map((choice) => (
          <View key={choice.id} style={styles.choice}>
            <View style={styles.grow}>
              <Text style={type.label}>{choice.label}</Text>
              <Text style={type.small}>{choice.detail}</Text>
            </View>
            <Switch
              accessibilityLabel={`${choice.label}. ${choice.detail}`}
              value={chosen.has(choice.id)}
              onValueChange={(on) =>
                setChosen((old) => {
                  const next = new Set(old);
                  if (on) next.add(choice.id);
                  else next.delete(choice.id);
                  if (on && choice.id === 'apps') next.add('operate');
                  if (!on && choice.id === 'operate') next.delete('apps');
                  return next;
                })
              }
            />
          </View>
        ))}
      </View>
      <Button label="Continue" tone="primary" disabled={!typed.trim()} onPress={() => void look()} />
    </Page>
  );
}

/** Says what stands between this phone and the computer. */
export function DirectStrip() {
  const { phase, message } = useDirect();
  if (phase === 'online') return null;
  if (phase === 'offline') {
    return (
      <Notice text={message} tone="warning">
        <Button label="Try now" tone="quiet" onPress={direct.retry} />
      </Notice>
    );
  }
  return <Notice text="Connecting to Globe…" />;
}

function Threads({ open, start }: {
  open: (thread: string) => void;
  /** Null for access that only reads. */
  start: (() => void) | null;
}) {
  const { host, grant, shell, phase, kept, launch } = useDirect();
  const [find, setFind] = useState('');
  const insets = useSafeAreaInsets();
  const now = useMinute();
  const name = visible(host!.label);

  async function leave() {
    if (await direct.disconnect()) return;
    Alert.alert(
      'Disconnected on this phone only',
      `${name} didn’t confirm it. Remove this phone’s session in Globe there, or it ends by itself within a day.`,
    );
  }

  function disconnect() {
    Alert.alert(
      `Disconnect from ${name}?`,
      'This phone forgets its access and what you wrote and didn’t send.',
      [
        { text: 'Cancel', style: 'cancel' },
        { text: 'Disconnect', style: 'destructive', onPress: () => void leave() },
      ],
    );
  }

  return (
    <FlatList
      data={shell ? ordered(shell, find) : []}
      keyExtractor={(row) => row.id}
      renderItem={({ item }) => <ThreadRow row={item} now={now} open={open} />}
      style={styles.screen}
      contentContainerStyle={[styles.list, { paddingBottom: insets.bottom + 16 }]}
      contentInsetAdjustmentBehavior="automatic"
      keyboardShouldPersistTaps="handled"
      keyboardDismissMode="on-drag"
      ListHeaderComponent={
        <View style={styles.head}>
          <DirectStrip />
          <View style={styles.card}>
            <Text accessibilityRole="header" style={type.title}>
              {shell ? visible(shell.project.title) : name}
            </Text>
            <Text style={type.small}>{name}</Text>
            <Text style={type.small}>{host!.origin}</Text>
            {grant ? (
              <Text style={type.small}>
                {granted(grant.permissions)} · until {timeLabel(grant.expires, now)}
              </Text>
            ) : null}
            {kept ? null : (
              <Text style={[type.small, { color: colors.warning }]}>
                This phone couldn’t save the access. You need a new link after a restart.
              </Text>
            )}
            <Button label="Disconnect" tone="danger" onPress={disconnect} />
          </View>
          {start ? (
            <>
              {launch.change?.state === 'uncertain' ? (
                <Notice text="A new thread wasn’t confirmed." tone="warning" />
              ) : null}
              <Button label={launch.change ? 'See the new thread' : 'New thread'} tone="primary" onPress={start} />
            </>
          ) : null}
          {shell && shell.threads.size > 5 ? (
            <FindField label="Find a thread" text={find} write={setFind} />
          ) : null}
        </View>
      }
      ListEmptyComponent={
        phase === 'online' ? (
          <Text style={[type.small, styles.empty]}>
            {find.trim()
              ? 'No thread matches.'
              : start
                ? 'No threads yet.'
                : 'No threads yet. Start one in Globe on the computer.'}
          </Text>
        ) : undefined
      }
    />
  );
}

function ThreadRow({ row, now, open }: { row: Row; now: number; open: (thread: string) => void }) {
  const title = visible(row.title) || 'Untitled';
  const status = statusLabel(row);
  const detail = [status, row.branch && visible(row.branch), ago(row.updated, now)].filter(Boolean).join(' · ');
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={`${title}, ${detail}`}
      onPress={() => open(row.id)}
      style={({ pressed }) => [styles.card, pressed && { backgroundColor: colors.chosen }]}
    >
      <Text numberOfLines={2} style={type.label}>{title}</Text>
      <Text numberOfLines={1} style={[type.small, row.status === 'waiting' && { color: colors.warning }]}>
        {detail}
      </Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  list: { padding: 16, gap: 8 },
  head: { gap: 12, paddingBottom: 8 },
  card: { gap: 4, padding: 16, borderRadius: 20, backgroundColor: colors.raised },
  choice: { minHeight: 56, flexDirection: 'row', alignItems: 'center', gap: 12 },
  grow: { flex: 1 },
  empty: { textAlign: 'center', padding: 24 },
  input: {
    minHeight: 50, borderRadius: 25, borderWidth: StyleSheet.hairlineWidth, borderColor: '#ffffff26',
    paddingHorizontal: 18, paddingVertical: 10, fontSize: 16, color: colors.text, backgroundColor: colors.raised,
  },
});
