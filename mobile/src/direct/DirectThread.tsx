// One thread of a direct project: its chat, and the tools that the session is
// allowed to use in the thread's checkout.

import { useHeaderHeight } from '@react-navigation/elements';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import * as Clipboard from 'expo-clipboard';
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ComponentType } from 'react';
import {
  AccessibilityInfo, ActivityIndicator, FlatList, KeyboardAvoidingView, Pressable, ScrollView, StyleSheet, Text, View,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { visible } from '../present.ts';
import type { Routes } from '../screens/routes.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Composer } from '../ui/Composer.tsx';
import { MarkdownBlock } from '../ui/Markdown.tsx';
import { useKeyboardHeight } from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { panelsFor, type PanelId } from './access.ts';
import { AskCard } from './Ask.tsx';
import Automation from './Automation.tsx';
import { promptProblem } from './client.ts';
import type { DirectContext } from './context.ts';
import { DirectStrip } from './Direct.tsx';
import Mcp from './Mcp.tsx';
import { direct, useDirect } from './platform.ts';
import Repository from './Repository.tsx';
import { createRows, type TranscriptRow } from './rows.ts';
import Terminal from './Terminal.tsx';

const PANELS: Record<PanelId, ComponentType<{ context: DirectContext }>> = {
  terminal: Terminal,
  repository: Repository,
  automation: Automation,
  mcp: Mcp,
};

export function DirectThreadScreen({ navigation, route }: NativeStackScreenProps<Routes, 'DirectThread'>) {
  const { thread } = route.params;
  const { host, grant, shell, context, notice } = useDirect();
  const [tab, setTab] = useState<PanelId | 'chat'>('chat');
  const header = useHeaderHeight();
  const row = shell?.threads.get(thread);
  const title = row ? visible(row.title) : '';

  useEffect(() => {
    direct.select(thread);
    return () => direct.select(null);
    // Access that changed has cleared the choice of thread.
  }, [thread, grant?.sessionId]);
  useLayoutEffect(() => navigation.setOptions({ title }), [navigation, title]);
  // Disconnected, expired or removed. The page below says which.
  useEffect(() => {
    if (!host) navigation.goBack();
  }, [host, navigation]);

  const panels = panelsFor(grant?.permissions ?? []);
  const shown = panels.some(({ id }) => id === tab) ? tab : 'chat';
  return (
    <View style={styles.screen}>
      {panels.length ? (
        <ScrollView
          horizontal
          accessibilityRole="tablist"
          showsHorizontalScrollIndicator={false}
          style={styles.tabs}
          contentContainerStyle={styles.tabRow}
        >
          {[{ id: 'chat' as const, label: 'Chat' }, ...panels].map(({ id, label }) => (
            <Pressable
              key={id}
              accessibilityRole="tab"
              accessibilityState={{ selected: id === shown }}
              onPress={() => setTab(id)}
              style={[styles.tab, id === shown && styles.on]}
            >
              <Text maxFontSizeMultiplier={CHROME_SCALE} style={[type.label, id !== shown && { color: colors.muted }]}>
                {label}
              </Text>
            </Pressable>
          ))}
        </ScrollView>
      ) : null}
      <View style={styles.strip}>
        <DirectStrip />
        {notice ? (
          <Notice text={visible(notice)}>
            <Button label="OK" tone="quiet" onPress={direct.dismissNotice} />
          </Notice>
        ) : null}
      </View>
      <KeyboardAvoidingView
        behavior="padding"
        keyboardVerticalOffset={header}
        style={shown === 'chat' ? styles.grow : styles.gone}
      >
        <Chat />
      </KeyboardAvoidingView>
      {context ? (
        <Panels key={keyOf(context)} context={context} shown={shown} />
      ) : shown === 'chat' ? null : (
        <View style={styles.middle}>
          <ActivityIndicator color={colors.text} />
          <Text style={type.small}>Waiting for this thread…</Text>
        </View>
      )}
    </View>
  );
}

const keys = new WeakMap<DirectContext, number>();
let lastKey = 0;
/** A new context is a new set of panels, with nothing left from the last. */
function keyOf(context: DirectContext): number {
  const key = keys.get(context) ?? ++lastKey;
  keys.set(context, key);
  return key;
}

/** A tool starts when it is first opened, and keeps its place behind the others. */
function Panels({ context, shown }: { context: DirectContext; shown: PanelId | 'chat' }) {
  const opened = useRef(new Set<PanelId>());
  if (shown !== 'chat') opened.current.add(shown);
  return (
    <>
      {[...opened.current].map((id) => {
        const Panel = PANELS[id];
        return (
          <View key={id} style={id === shown ? styles.grow : styles.gone}>
            <Panel context={context} />
          </View>
        );
      })}
    </>
  );
}

function Chat() {
  const { phase, selected, shell, detail, threadProblem, loadingEarlier, draft, change } = useDirect();
  const row = shell?.threads.get(selected ?? '');
  const insets = useSafeAreaInsets();
  const keyboard = useKeyboardHeight() > 0;
  const [toRows] = useState(createRows);
  const items = detail?.items;
  const rows = useMemo(() => toRows(items ?? []), [items, toRows]);
  const request = direct.request();
  const target = direct.target();
  const running = direct.activeRun() !== null;
  const closed = direct.sendProblem();
  const stopping = row?.stopping ?? false;

  return (
    <>
      <FlatList
        inverted
        data={rows}
        keyExtractor={(row) => row.key}
        renderItem={({ item }) => <TranscriptLine kind={item.kind} text={item.text} whole={item.whole} />}
        // Upside down, its end is the start of the chat.
        onEndReached={() => void direct.loadEarlier()}
        onEndReachedThreshold={0.5}
        // Someone who scrolled up keeps their place while a reply grows.
        maintainVisibleContentPosition={{ minIndexForVisible: 1, autoscrollToTopThreshold: 40 }}
        keyboardShouldPersistTaps="handled"
        keyboardDismissMode="interactive"
        style={styles.grow}
        contentContainerStyle={styles.lines}
        ListFooterComponent={
          loadingEarlier ? (
            <ActivityIndicator color={colors.muted} />
          ) : detail?.cursor ? (
            <Button label="Load earlier" tone="quiet" onPress={() => void direct.loadEarlier()} />
          ) : undefined
        }
      />
      {detail && !rows.length ? <Text style={[type.small, styles.empty]}>Nothing here yet.</Text> : null}
      {!detail && !threadProblem && phase === 'online' ? <ActivityIndicator color={colors.text} /> : null}
      <View style={[styles.bottom, { paddingBottom: keyboard ? 8 : insets.bottom + 4 }]}>
        {threadProblem ? (
          <Notice text={threadProblem} tone="warning">
            <Button label="Reload" tone="quiet" onPress={direct.reloadThread} />
          </Notice>
        ) : null}
        {change?.problem ? (
          <Notice text={visible(change.problem)} tone="warning">
            <Button label="OK" tone="quiet" onPress={direct.dismiss} />
          </Notice>
        ) : null}
        {row?.status === 'failed' && !change ? (
          <Notice text="The last reply failed. Globe on the computer has the details." tone="warning" />
        ) : null}
        {request ? (
          <AskCard
            key={request.key}
            request={request}
            sending={change !== null}
            answer={(given) => void direct.answer(request.key, given)}
          />
        ) : null}
        {closed ? <Notice text={closed} /> : null}
        {running || stopping ? (
          <Button
            // A press that began on one run must not stop the next.
            key={target}
            label={stopping || change?.kind === 'stop' ? 'Stopping…' : 'Stop'}
            tone="danger"
            disabled={stopping || change !== null}
            onPress={() => void direct.stop(target)}
          />
        ) : null}
        {/* It stays while the phone connects again, with what was written. */}
        {!closed && !request && (detail || draft) ? (
          <Writer
            placeholder={running ? 'The agent is working' : 'Message'}
            label={change?.kind === 'send' && change.state === 'pending' ? 'Sending' : 'Send'}
            disabled={!direct.canSend()}
            target={target}
          />
        ) : null}
      </View>
    </>
  );
}

/** Apart from the rest, so that a typed letter draws only the field. */
function Writer({ target, label, disabled, placeholder }: {
  /** The state of the thread that the button was drawn for. */
  target: string | null;
  label: string;
  disabled: boolean;
  placeholder: string;
}) {
  // At once and not with the next frame, or the field would undo fast typing.
  const text = useSyncExternalStore(direct.subscribe, () => direct.getState().draft);
  const [problem, setProblem] = useState('');
  return (
    <>
      {problem ? <Notice text={problem} tone="warning" /> : null}
      <Composer
        label="Message"
        placeholder={placeholder}
        text={text}
        write={(next) => {
          setProblem('');
          direct.write(next);
        }}
        send={{
          label,
          disabled,
          press() {
            const why = text && promptProblem(text);
            setProblem(why);
            if (!why) direct.send(target);
          },
        }}
      />
    </>
  );
}

async function copy(text: string) {
  await Clipboard.setStringAsync(text);
  AccessibilityInfo.announceForAccessibility('Message copied');
}

const TranscriptLine = memo(function TranscriptLine({ kind, text, whole }: Omit<TranscriptRow, 'key'>) {
  if (kind === 'tool') return <Text style={type.small}>Used {visible(text)}</Text>;
  return (
    <Pressable
      accessibilityActions={[{ name: 'copy', label: 'Copy message' }]}
      onAccessibilityAction={() => void copy(whole)}
      onLongPress={() => void copy(whole)}
      style={kind === 'prompt' && styles.prompt}
    >
      {kind === 'prompt' ? <Text style={type.body}>{text}</Text> : <MarkdownBlock raw={text} />}
    </Pressable>
  );
});

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  grow: { flex: 1 },
  gone: { display: 'none' },
  tabs: { flexGrow: 0 },
  tabRow: { gap: 6, paddingHorizontal: 12, paddingVertical: 6 },
  tab: { minHeight: 44, justifyContent: 'center', paddingHorizontal: 14, borderRadius: 22 },
  on: { backgroundColor: colors.chosen },
  strip: { gap: 8, paddingHorizontal: 12 },
  middle: { flex: 1, alignItems: 'center', justifyContent: 'center', gap: 12 },
  lines: { padding: 16, gap: 12 },
  empty: { textAlign: 'center', padding: 24 },
  bottom: { flexShrink: 1, gap: 8, paddingHorizontal: 12, paddingTop: 8 },
  prompt: {
    alignSelf: 'flex-end', maxWidth: '88%', paddingHorizontal: 14, paddingVertical: 10,
    borderRadius: 20, backgroundColor: colors.raised,
  },
});
