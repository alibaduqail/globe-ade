// A new thread in a project Globe already knows. It starts on Manual, and
// Bypass asks once more.

import { useHeaderHeight } from '@react-navigation/elements';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useEffect, useRef, useState } from 'react';
import {
  Alert,
  KeyboardAvoidingView,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import {
  PERMISSIONS,
  effortName,
  modelName,
  newThreadRows,
  spaceColors,
  visible,
  type PromptAction,
  type PromptRow,
} from '../present.ts';
import type { Permissions, Settings } from '../protocol.ts';
import { newThreadSettings } from '../threads.ts';
import { Button, ConnectionStrip, Notice, SpaceBadge } from '../ui/common.tsx';
import { client, useClient, useModels } from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { ModelSheet } from './ModelSheet.tsx';
import { PromptCard } from './Prompts.tsx';
import type { Routes } from './routes.ts';

export function NewThreadScreen({
  navigation,
  route,
}: NativeStackScreenProps<Routes, 'NewThread'>) {
  const state = useClient();
  const connected = state.connection.phase === 'connected';
  const [spaceId, setSpace] = useState(route.params?.space ?? null);
  const space = state.spaces.find((s) => s.id === spaceId) ?? state.spaces[0];
  const [text, setText] = useState(() => client.draft('new'));
  /** The field's text now. A press handler can be older than what the field shows. */
  const typed = useRef(text);
  const [chosen, setChosen] = useState<Settings | null>(null);
  const [permissions, setPermissions] = useState<Permissions>('manual');
  const [sheet, setSheet] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  /** The prompt that was just sent, watched until its thread exists. */
  const [sent, setSent] = useState<string | null>(null);
  const { groups, refresh } = useModels();
  const header = useHeaderHeight();
  const insets = useSafeAreaInsets();
  // For the list behind, which is where a thread started elsewhere shows up.
  useEffect(() => client.openList(), []);

  const settings: Settings | null = space
    ? { ...(chosen ?? newThreadSettings(space.model)), permissions }
    : null;
  const { accent } = spaceColors(space?.colors);
  const item = state.outbox.find((other) => other.id === sent);
  const waiting = item?.state === 'sending';

  useEffect(() => {
    if (item?.thread) navigation.replace('Thread', { id: item.thread });
  }, [item?.thread]);

  function write(next: string) {
    typed.current = next;
    setText(next);
    client.setDraft('new', next);
  }

  function start() {
    if (!space || !settings) return;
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
      'Start with Bypass permissions?',
      `${PERMISSIONS.bypass.meaning} The agent can change or delete anything you can.`,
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
  const rows = newThreadRows(state.outbox, connected).filter((row) => row.id === sent);

  return (
    <KeyboardAvoidingView behavior="padding" keyboardVerticalOffset={header} style={styles.screen}>
      <ScrollView
        contentContainerStyle={[styles.body, { paddingBottom: insets.bottom + 16 }]}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="interactive"
      >
        <ConnectionStrip state={state} live={connected} retry={client.retry} />

        <Text accessibilityRole="header" style={styles.heading}>
          Space
        </Text>
        <View style={styles.spaces}>
          {state.spaces.map((s) => (
            <Pressable
              key={s.id}
              accessibilityRole="radio"
              accessibilityState={{ checked: s.id === space?.id }}
              accessibilityLabel={visible(s.name)}
              onPress={() => {
                setSpace(s.id);
                setChosen(null);
              }}
              style={[styles.space, s.id === space?.id && styles.on]}
            >
              <SpaceBadge space={s} size={26} />
              <Text style={[type.body, styles.spaceName]}>{visible(s.name)}</Text>
            </Pressable>
          ))}
        </View>

        <TextInput
          accessibilityLabel="Prompt"
          placeholder="What should the agent do?"
          placeholderTextColor={colors.muted}
          value={text}
          onChangeText={write}
          multiline
          keyboardAppearance="dark"
          selectionColor={accent}
          style={styles.input}
        />

        {settings ? (
          <>
            <Text accessibilityRole="header" style={styles.heading}>
              Model
            </Text>
            <Button
              label={[modelName(groups, settings.model), effortName(groups, settings)]
                .filter(Boolean)
                .join(' · ')}
              hint="Changes the model and effort"
              onPress={() => {
                refresh();
                setSheet(true);
              }}
            />
            <Text accessibilityRole="header" style={styles.heading}>
              Permissions
            </Text>
            {(Object.keys(PERMISSIONS) as Permissions[]).map((level) => {
              const on = permissions === level;
              const warn = level === 'bypass';
              return (
                <Pressable
                  key={level}
                  accessibilityRole="radio"
                  accessibilityState={{ checked: on }}
                  // Without this VoiceOver reads the drawn circle aloud.
                  accessibilityLabel={`${warn ? 'Warning. ' : ''}${PERMISSIONS[level].label}. ${PERMISSIONS[level].meaning}`}
                  onPress={() => setPermissions(level)}
                  style={[styles.level, on && (warn ? styles.onWarning : styles.on)]}
                >
                  <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.body}>
                    {on ? '◉' : '○'}
                  </Text>
                  <View style={styles.levelText}>
                    <Text style={[type.body, warn && { color: colors.warning }]}>
                      {warn ? '⚠︎ ' : ''}
                      {PERMISSIONS[level].label}
                    </Text>
                    <Text style={type.small}>{PERMISSIONS[level].meaning}</Text>
                  </View>
                </Pressable>
              );
            })}
          </>
        ) : (
          <Notice text="No spaces yet. Add a project in Globe on your computer." inset />
        )}

        {problem ? <Notice text={problem} tone="warning" inset /> : null}
        {rows.map((row) => (
          <PromptCard key={row.id} row={row} act={act} />
        ))}
        <Button
          label={
            waiting
              ? 'Starting…'
              : permissions === 'bypass'
                ? 'Start with Bypass permissions'
                : 'Start thread'
          }
          tone="primary"
          accent={permissions === 'bypass' ? colors.warning : accent}
          disabled={!connected || !settings || !text.trim() || waiting}
          onPress={start}
        />
      </ScrollView>
      {settings ? (
        <ModelSheet
          open={sheet}
          groups={groups}
          settings={settings}
          change={setChosen}
          close={() => setSheet(false)}
        />
      ) : null}
    </KeyboardAvoidingView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 16, gap: 10 },
  heading: { ...type.small, fontWeight: '700', textTransform: 'uppercase', marginTop: 8 },
  spaces: { flexDirection: 'row', flexWrap: 'wrap', gap: 8 },
  spaceName: { flexShrink: 1 },
  space: {
    maxWidth: '100%',
    minHeight: 44,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 12,
    paddingVertical: 6,
    borderRadius: 14,
    backgroundColor: colors.chip,
  },
  on: { backgroundColor: colors.primary },
  onWarning: { backgroundColor: colors.warningBack },
  input: {
    minHeight: 110,
    maxHeight: 220,
    borderRadius: 14,
    padding: 14,
    fontSize: 16,
    color: colors.text,
    backgroundColor: colors.raised,
    textAlignVertical: 'top',
  },
  level: {
    minHeight: 52,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 12,
    padding: 12,
    borderRadius: 14,
    backgroundColor: colors.chip,
  },
  levelText: { flex: 1, gap: 2 },
});
