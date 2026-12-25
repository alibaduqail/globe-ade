// A new thread in a project Globe already knows. It starts on Manual, and
// Bypass asks once more.

import { useHeaderHeight } from '@react-navigation/elements';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useEffect, useRef, useState } from 'react';
import {
  Alert,
  KeyboardAvoidingView,
  ScrollView,
  StyleSheet,
  Text,
  View,
  type TextInputInstance,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { computerOf } from '../client.ts';
import {
  PERMISSIONS,
  visible,
  type PromptAction,
  type PromptRow,
} from '../present.ts';
import {
  computerFor,
  computerNames,
  connectionLine,
  firstSpace,
  isConnected,
  startingRows,
} from '../present-connect.ts';
import type { Permissions, Settings } from '../protocol.ts';
import { newThreadSettings } from '../threads.ts';
import { ChipFace, ConnectionStrip, Notice, SpaceBadge } from '../ui/common.tsx';
import { Composer } from '../ui/Composer.tsx';
import { Icon } from '../ui/Icon.tsx';
import { Menu } from '../ui/Menu.tsx';
import { client, useClient, useKeyboardHeight, useModels } from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { PromptCard } from './Prompts.tsx';
import type { Routes } from './routes.ts';

export function NewThreadScreen({
  navigation,
  route,
}: NativeStackScreenProps<Routes, 'NewThread'>) {
  const state = useClient();
  const { space: spaceId, chosen } = route.params ?? {};
  /** The space that is on screen. It stays when another computer comes or goes. */
  const shown = useRef<string | null>(null);
  const find = (id: string | null | undefined) => state.spaces.find((s) => s.id === id);
  const space = find(spaceId) ?? find(shown.current) ?? firstSpace(state);
  shown.current = space?.id ?? null;
  const computer = space ? computerFor(state, space.id) : state.computers[0];
  const connected = isConnected(computer);
  const names = computerNames(state.computers);
  const where = names.get(computer?.key ?? '');
  const [text, setText] = useState(() => client.draft('new'));
  /** The field's text now. A press handler can be older than what the field shows. */
  const typed = useRef(text);
  const [permissions, setPermissions] = useState<Permissions>('manual');
  const [problem, setProblem] = useState<string | null>(null);
  /** The prompt that was just sent, watched until its thread exists. */
  const [sent, setSent] = useState<string | null>(null);
  const { groups, refresh } = useModels(computer?.key);
  const header = useHeaderHeight();
  const insets = useSafeAreaInsets();
  const keyboard = useKeyboardHeight() > 0;
  const field = useRef<TextInputInstance>(null);
  // Not before the screen is in place. Until then the header's height is a
  // guess, and the keyboard would cover the edge of the composer.
  useEffect(
    () => navigation.addListener('transitionEnd', () => field.current?.focus()),
    [navigation],
  );
  // For the list behind, which is where a thread started elsewhere shows up.
  useEffect(() => client.openList(), []);

  const settings: Settings | null = space
    ? { ...(chosen ?? newThreadSettings(space.model)), permissions }
    : null;
  const item = state.outbox.find((other) => other.id === sent);
  const waiting = item?.state === 'sending';
  const bypass = permissions === 'bypass';

  useEffect(() => {
    if (item?.thread) navigation.replace('Thread', { id: item.thread });
  }, [item?.thread]);

  function write(next: string) {
    typed.current = next;
    setText(next);
    client.setDraft('new', next);
  }

  function start() {
    if (!space || !settings || !typed.current.trim()) return;
    const send = () => {
      setProblem(null);
      try {
        setSent(client.startThread(space.id, typed.current, settings));
        write('');
      } catch {
        setProblem('This phone couldn’t save the prompt, so it wasn’t sent.');
      }
    };
    if (settings.permissions !== 'bypass') return send();
    Alert.alert(
      'Start with Full access?',
      'The agent can then run any command as you, change or delete any file you can, and merge and push. It won’t ask, and Globe can’t undo it.',
      [
        { text: 'Cancel', style: 'cancel' },
        { text: 'Start anyway', style: 'destructive', onPress: send },
      ],
    );
  }

  function act(action: PromptAction, row: PromptRow) {
    if (action === 'again') return void setSent(client.sendAgain(row.id));
    if (action === 'edit') write([typed.current, row.text].filter(Boolean).join('\n'));
    client.discard(row.id);
    setSent(null);
  }

  // Shown here while this screen waits; the list shows any that are left.
  const rows = startingRows(state).filter((row) => row.id === sent);

  return (
    <KeyboardAvoidingView behavior="padding" keyboardVerticalOffset={header} style={styles.screen}>
      <ScrollView
        style={styles.screen}
        contentContainerStyle={styles.body}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="interactive"
      >
        <ConnectionStrip
          line={connected ? null : connectionLine(computer, state.connect, Date.now())}
          retry={() => client.retry(computer?.key)}
          account={() => navigation.navigate('Account')}
        />
        {rows.map((row) => (
          <PromptCard key={row.id} row={row} act={act} />
        ))}
        {rows.length ? null : (
          <View style={styles.middle}>
            {space ? <SpaceBadge space={space} size={52} /> : null}
            <Text
              accessibilityRole="header"
              maxFontSizeMultiplier={CHROME_SCALE}
              style={[type.title, styles.ask]}
            >
              {space ? `What should happen in\n${visible(space.name)}?` : 'No spaces yet'}
            </Text>
            {where && space ? <Text style={type.small}>On {where}</Text> : null}
            {space ? null : (
              <Text style={[type.small, styles.center]}>
                Add a project in Globe on your computer.
              </Text>
            )}
          </View>
        )}
      </ScrollView>
      <View style={[styles.bottom, { paddingBottom: keyboard ? 8 : insets.bottom + 4 }]}>
        {problem ? <Notice text={problem} tone="warning" /> : null}
        {space ? (
          <View style={styles.chips}>
            <Menu
              label={['Space', visible(space.name), where].filter(Boolean).join(', ')}
              style={styles.chip}
              items={state.spaces.map((s) => ({
                label: visible(s.name),
                detail: names.get(computerOf(s.id)),
                on: s.id === space.id,
                mark: <SpaceBadge space={s} />,
                // Another space starts with its own model.
                onPress: () => navigation.setParams({ space: s.id, chosen: undefined }),
              }))}
            >
              <ChipFace
                mark={<SpaceBadge space={space} size={18} />}
                label={visible(space.name)}
                color={colors.text}
              />
            </Menu>
            <Menu
              label={`Permissions, ${PERMISSIONS[permissions].label}`}
              style={styles.chip}
              items={(Object.keys(PERMISSIONS) as Permissions[]).map((level) => ({
                label: PERMISSIONS[level].label,
                detail: PERMISSIONS[level].meaning,
                on: level === permissions,
                warn: level === 'bypass',
                onPress: () => setPermissions(level),
              }))}
            >
              <ChipFace
                mark={
                  <Icon
                    name={bypass ? 'warning-outline' : 'shield-checkmark-outline'}
                    size={15}
                    color={bypass ? colors.warning : colors.muted}
                  />
                }
                label={PERMISSIONS[permissions].label}
                color={bypass ? colors.warning : colors.text}
              />
            </Menu>
          </View>
        ) : null}
        <Composer
          field={field}
          text={text}
          write={write}
          placeholder="Ask the agent"
          groups={groups}
          settings={settings}
          changeModel={() => {
            if (!settings || !computer) return;
            refresh();
            navigation.navigate('Model', { from: route.key, settings, computer: computer.key });
          }}
          send={{
            label: waiting
              ? 'Starting'
              : bypass
                ? 'Start with Full access'
                : 'Start the thread',
            disabled: !connected || !settings || waiting,
            press: start,
          }}
        />
      </View>
    </KeyboardAvoidingView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { flexGrow: 1, padding: 12, gap: 10 },
  middle: { flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24, gap: 14 },
  ask: { fontSize: 20, lineHeight: 26, textAlign: 'center' },
  center: { textAlign: 'center' },
  bottom: { gap: 8, paddingHorizontal: 12, paddingTop: 6 },
  chips: { flexDirection: 'row', gap: 8 },
  chip: { flexShrink: 1 },
});
