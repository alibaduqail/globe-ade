// One thread: the reply as it arrives, its requests, the queue and the composer.

import { useHeaderHeight } from '@react-navigation/elements';
import { useIsFocused } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { FlashList, type FlashListRef } from '@shopify/flash-list';
import * as Clipboard from 'expo-clipboard';
import * as Haptics from 'expo-haptics';
import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import {
  AccessibilityInfo,
  ActivityIndicator,
  Keyboard,
  KeyboardAvoidingView,
  Pressable,
  ScrollView,
  type ScrollViewInstance,
  StyleSheet,
  Text,
  TextInput,
  View,
  useWindowDimensions,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import {
  STATE_COLORS,
  denyText,
  effortName,
  isAtEnd,
  modelName,
  otherQueued,
  permissionNotes,
  promptRows,
  providerName,
  replyNotice,
  runningTurn,
  sawEnd,
  spaceColors,
  stillFollowing,
  visible,
  type PromptAction,
  type PromptRow,
} from '../present.ts';
import type { Answer, Item, Settings, Turn } from '../protocol.ts';
import { createRows, replyText, type Row } from '../rows.ts';
import { stateLabel } from '../threads.ts';
import { Button, ConnectionStrip, Notice } from '../ui/common.tsx';
import { MarkdownBlock } from '../ui/Markdown.tsx';
import {
  client,
  useAppActive,
  useClient,
  useKeyboardShown,
  useModels,
  useReduceMotion,
} from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { ModelSheet } from './ModelSheet.tsx';
import { PromptCard } from './Prompts.tsx';
import { RequestCard } from './Request.tsx';
import type { Routes } from './routes.ts';

const NO_TURNS: Turn[] = [];

export function ThreadScreen({ navigation, route }: NativeStackScreenProps<Routes, 'Thread'>) {
  const { id } = route.params;
  const state = useClient();
  const connected = state.connection.phase === 'connected';
  const view = state.open[id];
  const thread = state.threads.find((t) => t.id === id);
  const space = state.spaces.find((s) => s.id === thread?.space);
  const status = view?.status ?? null;
  const turns = view?.turns ?? NO_TURNS;
  const live = view?.live ?? false;
  const { accent } = spaceColors(space?.colors);

  useEffect(() => client.openThread(id), [id]);
  useLayoutEffect(() => {
    navigation.setOptions({ title: visible(thread?.title ?? 'Thread') });
  }, [navigation, thread?.title]);

  // ----- the list -----

  const [build] = useState(createRows);
  // Typing redraws this screen. The list is rebuilt only when the turns change.
  const rows = useMemo(() => build(turns), [build, turns]);
  const list = useRef<FlashListRef<Row>>(null);
  const waiting = useRef<ScrollViewInstance>(null);
  const [atEnd, setAtEnd] = useState(false);
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set());
  const [loading, setLoading] = useState(false);
  const reduceMotion = useReduceMotion();

  /** Whether the list stays at its end as the thread grows. */
  const following = useRef(true);
  const dragging = useRef(false);
  const place = useRef({ y: 0, content: 0, height: 0 });

  // The scroll view's own end. FlashList's jumps about on the way there.
  const scrollToEnd = (animated: boolean) => {
    // FlashList types this as the component, and it is the instance.
    const view = list.current?.getNativeScrollRef() as ScrollViewInstance | null | undefined;
    view?.scrollToEnd({ animated });
  };

  /** For the user's own wish to be at the end: they sent, or asked for it. */
  function follow() {
    following.current = true;
    scrollToEnd(!reduceMotion);
  }

  /** New rows, a taller reply, or less room for the list. */
  function resized(size: { content: number } | { height: number }) {
    Object.assign(place.current, size);
    if (following.current) scrollToEnd(false);
    else setAtEnd(isAtEnd(place.current));
  }

  const toggle = useCallback((key: string) => {
    setOpened((old) => {
      const next = new Set(old);
      if (!next.delete(key)) {
        next.add(key);
        // What they opened to read must stay where it is.
        following.current = false;
      }
      return next;
    });
  }, []);

  /** Reads the text at the press, so that a row holds no more than it draws. */
  const copy = useCallback(
    (turn: string, what: 'prompt' | 'reply') => {
      const found = client.getState().open[id]?.turns.find((t) => t.id === turn);
      const text = found && (what === 'prompt' ? found.prompt : replyText(found));
      if (!text) return;
      void Clipboard.setStringAsync(text);
      AccessibilityInfo.announceForAccessibility('Copied');
    },
    [id],
  );

  function loadEarlier() {
    if (loading || !connected || !view?.earlier) return;
    setLoading(true);
    void client.loadEarlier(id).finally(() => setLoading(false));
  }

  const placeOf = (event: NativeScrollEvent, y = event.contentOffset.y) => ({
    y,
    content: event.contentSize.height,
    height: event.layoutMeasurement.height,
  });

  function scrolled({ nativeEvent }: NativeSyntheticEvent<NativeScrollEvent>) {
    const now = placeOf(nativeEvent);
    if (!dragging.current) {
      following.current = stillFollowing(following.current, place.current, now);
    }
    place.current = now;
    setAtEnd(isAtEnd(now));
  }

  function released({ nativeEvent }: NativeSyntheticEvent<NativeScrollEvent>) {
    dragging.current = false;
    // Where a flick will come to rest, which only iOS says.
    following.current = isAtEnd(placeOf(nativeEvent, nativeEvent.targetContentOffset?.y));
  }

  // The computer counts the thread as read once its end has been on screen.
  const saw = sawEnd({
    focused: useIsFocused(),
    active: useAppActive(),
    atEnd,
    live,
    unread: status?.unread ?? false,
  });
  useEffect(() => {
    if (saw) void client.markRead(id);
  }, [saw, id]);

  // ----- the composer -----

  const [draft, setDraftText] = useState(() => client.draft(id));
  /** The field's text now. A press handler can be older than what the field shows. */
  const typed = useRef(draft);
  const setDraft = useCallback(
    (text: string) => {
      typed.current = text;
      setDraftText(text);
      client.setDraft(id, text);
    },
    [id],
  );
  const [chosen, setChosen] = useState<Settings | null>(null);
  const [sheet, setSheet] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const { groups, refresh } = useModels();
  // Model and effort are the user's choice. Permissions are the thread's.
  const settings: Settings | null =
    status && chosen
      ? { ...chosen, permissions: status.settings.permissions }
      : (status?.settings ?? null);

  const request = status?.requests[0];
  /** The request that was open while the draft was empty, so that it answers. */
  const replyTo = useRef<string | null>(null);
  if (!draft.trim()) replyTo.current = request?.id ?? null;
  const reason = request ? denyText(draft, replyTo.current, request.id) : undefined;

  const running = runningTurn(turns);
  const stopping = running?.state === 'stopping' || status?.state === 'stopping';
  /** The turn that was on screen when the finger went down on Stop. */
  const stopTarget = useRef<string | null>(null);

  function send() {
    const text = typed.current;
    if (!status || !settings || !text.trim()) return;
    setNotice(null);
    try {
      client.sendPrompt(id, text, settings, status.settings);
      setDraft('');
      // The reply and the prompt's state need the room.
      Keyboard.dismiss();
      follow();
    } catch {
      setNotice('This phone couldn’t save the prompt, so it wasn’t sent. Your text is still here.');
    }
  }

  async function answer(requestId: string, value: Answer) {
    // It may have closed since the screen was drawn.
    if (!client.getState().open[id]?.status?.requests.some((r) => r.id === requestId)) {
      setNotice('Your answer didn’t count. The request was already answered or withdrawn.');
      return;
    }
    setNotice(null);
    if (value.kind === 'deny' && value.message !== undefined) {
      value = { kind: 'deny', message: typed.current };
    }
    if (value.kind !== 'choices') {
      void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Medium);
    }
    const reply = await client.answer(id, requestId, value);
    setNotice(replyNotice(reply, 'answer'));
    if (reply.kind === 'result' && value.kind === 'deny' && value.message) setDraft('');
  }

  async function stop(turn: string) {
    setNotice(null);
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Heavy);
    setNotice(replyNotice(await client.stopTurn(id, turn), 'stop'));
  }

  function act(action: PromptAction, row: PromptRow) {
    if (action === 'discard') return client.discard(row.id);
    if (action === 'again') {
      if (!status || !settings) return;
      return void client.sendAgain(row.id, { settings, seen: status.settings });
    }
    setDraft([typed.current, row.text].filter(Boolean).join('\n'));
    client.discard(row.id);
  }

  // ----- drawing -----

  const header = useHeaderHeight();
  const insets = useSafeAreaInsets();
  const keyboard = useKeyboardShown();
  const { fontScale } = useWindowDimensions();
  const pending = promptRows(state.outbox, id, view, connected);
  const queued = otherQueued(state.outbox, view);
  const gone = view?.error ?? null;
  const archived = thread?.archived || gone?.code === 'archived';
  const where = [space?.name, thread?.title].filter(Boolean).map((s) => visible(s!)).join(' · ');

  return (
    <KeyboardAvoidingView behavior="padding" keyboardVerticalOffset={header} style={styles.screen}>
      <ConnectionStrip state={state} live={live || !!gone} retry={client.retry} />
      <View style={styles.meta}>
        {thread ? (
          <Text
            maxFontSizeMultiplier={CHROME_SCALE}
            numberOfLines={2}
            style={[type.small, styles.metaText]}
          >
            <Text style={{ color: STATE_COLORS[status?.state ?? thread.state], fontWeight: '600' }}>
              {stateLabel(status ?? thread)}
            </Text>
            {` · ${visible(space?.name ?? '')}`}
            {thread.branch ? ` · ${visible(thread.branch)}` : ''}
          </Text>
        ) : null}
        <View style={styles.permissions}>
          {permissionNotes(status).map((note) => (
            <Text
              key={note.text}
              maxFontSizeMultiplier={CHROME_SCALE}
              style={[styles.permission, note.bypass && styles.bypass]}
            >
              {note.text}
            </Text>
          ))}
        </View>
      </View>
      {status?.error ? <Notice text={visible(status.error)} tone="warning" /> : null}
      {gone && !archived ? (
        <Notice
          text={gone.code === 'not_found' ? 'This thread is gone.' : visible(gone.message)}
          tone="warning"
        />
      ) : null}

      {/* An open request and the keyboard leave no room worth keeping for the list. */}
      <View style={[styles.list, keyboard && request && styles.squeezed]}>
        {rows.length ? (
          <FlashList
            ref={list}
            data={rows}
            keyExtractor={(row) => row.key}
            getItemType={(row) => row.type}
            extraData={opened}
            renderItem={({ item }) => (
              <RowView
                row={item}
                open={opened.has(item.key)}
                accent={accent}
                waiting={item.type === 'end' && status?.state === 'waiting'}
                toggle={toggle}
                copy={copy}
              />
            )}
            // Following the end is this screen's job. FlashList's own looks
            // after the new rows are in, and then finds itself too far up.
            maintainVisibleContentPosition={{ startRenderingFromBottom: true }}
            onLoad={() => setAtEnd(true)}
            onScroll={scrolled}
            scrollEventThrottle={32}
            onScrollBeginDrag={() => {
              dragging.current = true;
              following.current = false;
            }}
            onScrollEndDrag={released}
            onContentSizeChange={(_, content) => resized({ content })}
            onLayout={({ nativeEvent }) => resized({ height: nativeEvent.layout.height })}
            onStartReached={loadEarlier}
            onStartReachedThreshold={0.5}
            // A tap on the status bar animates to the top. If earlier turns
            // arrive on the way, FlashList loses its place and draws nothing.
            scrollsToTop={!view?.earlier}
            keyboardDismissMode="interactive"
            contentContainerStyle={styles.listContent}
            ListHeaderComponent={
              view?.earlier ? (
                loading ? (
                  <ActivityIndicator color={colors.muted} style={styles.earlier} />
                ) : (
                  <Button
                    label="Load earlier"
                    tone="quiet"
                    disabled={!connected}
                    onPress={loadEarlier}
                  />
                )
              ) : null
            }
          />
        ) : (
          <View style={styles.middle}>
            {live ? (
              <Text style={type.small}>Nothing here yet.</Text>
            ) : connected && !gone ? (
              <ActivityIndicator color={colors.text} />
            ) : (
              <Text style={[type.small, styles.center]}>
                This thread isn’t saved on this phone yet.
              </Text>
            )}
          </View>
        )}
        {atEnd || !rows.length ? null : (
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Jump to the end"
            onPress={follow}
            style={styles.jump}
          >
            <Text allowFontScaling={false} style={styles.jumpText}>
              ↓
            </Text>
          </Pressable>
        )}
      </View>

      <View style={[styles.bottom, { paddingBottom: keyboard ? 8 : insets.bottom + 4 }]}>
        {notice ? (
          <Notice text={notice} tone="warning" inset>
            <Button label="OK" tone="quiet" onPress={() => setNotice(null)} />
          </Notice>
        ) : null}
        {request ? (
          <RequestCard
            key={JSON.stringify(request)}
            request={request}
            agent={providerName(status!.settings.model.provider)}
            where={where}
            count={status!.requests.length}
            live={live}
            reason={reason}
            accent={accent}
            answer={(value) => void answer(request.id, value)}
          />
        ) : null}
        {/* Typing under an open request, there is no room for both. */}
        {(pending.length || queued.length) && !(keyboard && request) ? (
          // The newest is at the bottom, so that is what shows.
          <ScrollView
            ref={waiting}
            onContentSizeChange={() => waiting.current?.scrollToEnd({ animated: false })}
            style={{ maxHeight: 150 * Math.min(fontScale, 1.6), flexGrow: 0 }}
          >
            <View style={styles.pending}>
              {queued.map((prompt, i) => (
                <View key={prompt.id ?? i} style={styles.queued}>
                  <Text style={[type.small, styles.bold]}>
                    {status?.queue.paused ? 'Queued, paused on your computer' : 'Queued'}
                  </Text>
                  <Text numberOfLines={2} style={type.body}>
                    {visible(prompt.text)}
                  </Text>
                </View>
              ))}
              {pending.map((row) => (
                <PromptCard key={row.id} row={row} act={act} />
              ))}
            </View>
          </ScrollView>
        ) : null}

        {archived ? (
          <Notice text="This thread is archived. Restore it on your computer to continue." inset />
        ) : (
          <View style={styles.composer}>
            <TextInput
              accessibilityLabel="Prompt"
              maxFontSizeMultiplier={CHROME_SCALE}
              placeholder={running ? 'Queue a prompt' : 'Ask the agent'}
              placeholderTextColor={colors.muted}
              value={draft}
              onChangeText={setDraft}
              multiline
              keyboardAppearance="dark"
              selectionColor={accent}
              style={styles.input}
            />
            <View style={styles.controls}>
              {settings ? (
                <Pressable
                  accessibilityRole="button"
                  accessibilityLabel={`Model ${modelName(groups, settings.model)}, effort ${effortName(groups, settings) ?? 'none'}. Change.`}
                  onPress={() => {
                    refresh();
                    setSheet(true);
                  }}
                  style={styles.model}
                >
                  <Text maxFontSizeMultiplier={CHROME_SCALE} numberOfLines={1} style={type.small}>
                    {[modelName(groups, settings.model), effortName(groups, settings)]
                      .filter(Boolean)
                      .join(' · ')}
                  </Text>
                </Pressable>
              ) : null}
              <View style={styles.spacer} />
              {running ? (
                <Pressable
                  accessibilityRole="button"
                  accessibilityLabel={stopping ? 'Stopping' : 'Stop the turn'}
                  accessibilityState={{ disabled: stopping || !live }}
                  disabled={stopping || !live}
                  onPressIn={() => (stopTarget.current = running.id)}
                  onPress={() => stopTarget.current && void stop(stopTarget.current)}
                  style={[styles.stop, (stopping || !live) && styles.off]}
                >
                  <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.stopText}>
                    {stopping ? 'Stopping…' : '■ Stop'}
                  </Text>
                </Pressable>
              ) : null}
              <Button
                label={running ? 'Queue' : 'Send'}
                tone="primary"
                accent={accent}
                disabled={!connected || !settings || !draft.trim()}
                onPress={send}
              />
            </View>
          </View>
        )}
      </View>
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

const ENDS = {
  completed: ['Done', colors.muted],
  failed: ['Failed', colors.danger],
  interrupted: ['Stopped', colors.muted],
  abandoned: ['Ended early: the agent’s process stopped', colors.danger],
  queued: ['Waiting to start', colors.muted],
  running: ['Working…', STATE_COLORS.running],
  stopping: ['Stopping…', STATE_COLORS.stopping],
} as const;

/** Memoized: a row redraws only when its own object or fold changes. */
const RowView = memo(function RowView({
  row,
  open,
  accent,
  waiting,
  toggle,
  copy,
}: {
  row: Row;
  open: boolean;
  accent: string;
  /** The running turn has stopped to ask. */
  waiting: boolean;
  toggle: (key: string) => void;
  copy: (turn: string, what: 'prompt' | 'reply') => void;
}) {
  switch (row.type) {
    case 'prompt':
      return (
        <Pressable
          accessibilityLabel={`You: ${row.text}`}
          accessibilityHint="Hold to copy"
          accessibilityActions={[{ name: 'copy', label: 'Copy' }]}
          onAccessibilityAction={() => copy(row.turn, 'prompt')}
          onLongPress={() => copy(row.turn, 'prompt')}
          style={styles.prompt}
        >
          <Text style={[type.body, { color: colors.bubbleText }]}>{row.text}</Text>
        </Pressable>
      );
    case 'block':
      return (
        <View style={styles.row}>
          <MarkdownBlock raw={row.raw} accent={accent} />
        </View>
      );
    case 'fold':
      return <Fold item={row.item} open={open} toggle={() => toggle(row.key)} />;
    case 'end': {
      const [label, color] =
        waiting && row.state === 'running'
          ? ['Waiting for you', STATE_COLORS.waiting]
          : ENDS[row.state];
      const busy = row.state === 'running' || row.state === 'stopping';
      return (
        <View style={styles.row}>
          <View style={styles.end}>
            {busy ? <ActivityIndicator size="small" color={color} /> : null}
            <Text style={[type.small, styles.endText, { color }]}>{label}</Text>
            {busy || row.state === 'queued' ? null : (
              <Button label="Copy reply" tone="quiet" onPress={() => copy(row.turn, 'reply')} />
            )}
          </View>
          {row.errors ? (
            <Text selectable style={[type.small, { color: colors.danger }]}>
              {visible(row.errors)}
            </Text>
          ) : null}
        </View>
      );
    }
  }
});

function Fold({ item, open, toggle }: { item: Item; open: boolean; toggle: () => void }) {
  if (item.kind === 'text') return null;
  const title = item.kind === 'thinking' ? 'Thinking' : visible(item.name);
  const summary = item.kind === 'tool' ? visible(item.input) : '';
  const result = {
    running: 'Running',
    done: item.kind === 'tool' ? 'Done' : '',
    failed: 'Failed',
    aborted: 'Cut off',
    streaming: '…',
  }[item.state];
  const color =
    item.state === 'failed' ? colors.danger : item.state === 'done' ? colors.ok : colors.muted;
  return (
    <View style={styles.row}>
      <View style={styles.fold}>
        <Pressable
          accessibilityRole="button"
          accessibilityState={{ expanded: open }}
          accessibilityLabel={`${title} ${summary} ${result}`}
          onPress={toggle}
          style={styles.foldHead}
        >
          <Text style={type.small}>{open ? '▾' : '▸'}</Text>
          <Text numberOfLines={1} style={[type.small, styles.foldTitle]}>
            <Text style={styles.foldName}>{title}</Text>
            {summary ? `  ${summary}` : ''}
          </Text>
          <Text style={[type.small, { color }]}>{result}</Text>
        </Pressable>
        {open ? (
          <View style={styles.foldBody}>
            {item.kind === 'thinking' ? (
              <Text selectable style={type.small}>
                {item.text}
              </Text>
            ) : (
              <>
                <Output label="Input" text={item.input} />
                {item.state === 'done' || item.state === 'failed' ? (
                  <>
                    <Output label="Output" text={item.output} />
                    {item.shortened ? (
                      <Text style={[type.small, { color: colors.warning }]}>
                        Shortened by your computer. The whole output is there.
                      </Text>
                    ) : null}
                  </>
                ) : null}
              </>
            )}
          </View>
        ) : null}
      </View>
    </View>
  );
}

function Output({ label, text }: { label: string; text: string }) {
  return (
    <View>
      <Text style={type.small}>{label}</Text>
      <ScrollView horizontal>
        <Text selectable style={type.code}>
          {visible(text) || ' '}
        </Text>
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  meta: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 16,
    paddingVertical: 6,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
  },
  metaText: { flex: 1 },
  permissions: { flexShrink: 1, alignItems: 'flex-end', gap: 4 },
  permission: {
    ...type.small,
    fontWeight: '600',
    paddingHorizontal: 8,
    paddingVertical: 3,
    borderRadius: 8,
    overflow: 'hidden',
    backgroundColor: colors.chip,
  },
  bypass: { color: colors.warning, backgroundColor: colors.warningBack },
  list: { flex: 1, flexShrink: 1, minHeight: 60 },
  squeezed: { minHeight: 0 },
  listContent: { paddingVertical: 8 },
  earlier: { minHeight: 44 },
  middle: { flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 },
  center: { textAlign: 'center' },
  jump: {
    position: 'absolute',
    right: 14,
    bottom: 10,
    width: 44,
    height: 44,
    borderRadius: 22,
    alignItems: 'center',
    justifyContent: 'center',
    backgroundColor: colors.raised,
    borderWidth: 1,
    borderColor: colors.line,
  },
  jumpText: { color: colors.text, fontSize: 20 },
  row: { paddingHorizontal: 16 },
  prompt: {
    alignSelf: 'flex-end',
    maxWidth: '88%',
    marginHorizontal: 16,
    marginTop: 18,
    marginBottom: 8,
    paddingHorizontal: 16,
    paddingVertical: 11,
    borderRadius: 18,
    borderBottomRightRadius: 6,
    backgroundColor: colors.bubble,
  },
  end: { flexDirection: 'row', alignItems: 'center', gap: 8, minHeight: 44 },
  endText: { flex: 1 },
  fold: { marginVertical: 3, borderRadius: 10, backgroundColor: colors.raised },
  foldHead: {
    minHeight: 44,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 12,
  },
  foldTitle: { flex: 1 },
  foldName: { fontWeight: '600', color: colors.text },
  foldBody: {
    gap: 8,
    padding: 12,
    backgroundColor: colors.code,
    borderBottomLeftRadius: 10,
    borderBottomRightRadius: 10,
  },
  bottom: { flexShrink: 1, gap: 8, paddingHorizontal: 10, paddingTop: 6 },
  pending: { gap: 8 },
  queued: { borderRadius: 14, padding: 12, gap: 4, backgroundColor: colors.raised },
  bold: { fontWeight: '600' },
  composer: {
    borderRadius: 20,
    padding: 6,
    backgroundColor: colors.raised,
    borderWidth: 1,
    borderColor: colors.line,
  },
  input: {
    minHeight: 44,
    maxHeight: 130,
    paddingHorizontal: 10,
    paddingTop: 11,
    paddingBottom: 11,
    fontSize: 16,
    color: colors.text,
  },
  controls: { flexDirection: 'row', alignItems: 'center', gap: 8 },
  model: {
    minHeight: 44,
    flexShrink: 1,
    justifyContent: 'center',
    paddingHorizontal: 12,
    borderRadius: 12,
    backgroundColor: colors.chip,
  },
  spacer: { flex: 1 },
  stop: {
    minHeight: 44,
    justifyContent: 'center',
    paddingHorizontal: 14,
    borderRadius: 12,
    backgroundColor: colors.chip,
  },
  stopText: { color: colors.danger, fontSize: 16, fontWeight: '600' },
  off: { opacity: 0.4 },
});
