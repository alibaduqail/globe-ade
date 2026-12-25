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
  Alert,
  Pressable,
  ScrollView,
  type ScrollViewInstance,
  Platform,
  StyleSheet,
  Text,
  View,
  useWindowDimensions,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import {
  PERMISSIONS,
  STATE_COLORS,
  TAKEN,
  comingLabel,
  denyText,
  isAtEnd,
  lostNotice,
  otherQueued,
  permissionNotes,
  picturesNote,
  promptRows,
  providerName,
  replyNotice,
  runningTurn,
  sawEnd,
  stillFollowing,
  visible,
  type PromptAction,
  type PromptRow,
} from '../present.ts';
import type { ActReply } from '../acts.ts';
import { computerFor, computerNames, connectionLine, isConnected } from '../present-connect.ts';
import {
  offers,
  organizeNotice,
  pausedText,
  queueRows,
  threadActs,
} from '../present-organize.ts';
import type { Answer, Item, Organize, Settings, Turn } from '../protocol.ts';
import { createRows, replyText, type Row } from '../rows.ts';
import { isRunning, stateLabel } from '../threads.ts';
import { Button, ConnectionStrip, IconButton, Notice } from '../ui/common.tsx';
import { Composer } from '../ui/Composer.tsx';
import { headerActions } from '../ui/header.tsx';
import { Icon, type IconName } from '../ui/Icon.tsx';
import { MarkdownBlock } from '../ui/Markdown.tsx';
import {
  client,
  useAppActive,
  useClient,
  useKeyboardHeight,
  useModels,
  useReduceMotion,
} from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { PromptCard } from './Prompts.tsx';
import { ARM_MS, RequestCard } from './Request.tsx';
import type { Routes } from './routes.ts';

const NO_TURNS: Turn[] = [];

export function ThreadScreen({ navigation, route }: NativeStackScreenProps<Routes, 'Thread'>) {
  const { id } = route.params;
  const state = useClient();
  const computer = computerFor(state, id);
  const connected = isConnected(computer);
  const view = state.open[id];
  const thread = state.threads.find((t) => t.id === id);
  const space = state.spaces.find((s) => s.id === thread?.space);
  const status = view?.status ?? null;
  const turns = view?.turns ?? NO_TURNS;
  const live = view?.live ?? false;

  useEffect(() => client.openThread(id), [id]);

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
  const { chosen } = route.params;
  const [notice, setNotice] = useState<{ text: string; good?: boolean } | null>(null);
  const { groups, refresh } = useModels(computer?.key);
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
  const acts = state.acts.filter(({ message }) => 'thread' in message && message.thread === id);
  const lost = acts.find((act) => act.lost);
  const answering = acts.flatMap(({ message }) =>
    message.op === 'answer' && message.request === request?.id ? [message.answer.kind] : [],
  )[0];
  const stopping =
    running?.state === 'stopping' ||
    status?.state === 'stopping' ||
    acts.some(({ message }) => message.op === 'stop' && message.turn === running?.id);
  /** The turn that was on screen when the finger went down on Stop. */
  const stopTarget = useRef<string | null>(null);
  const sentAt = useRef(0);

  function send() {
    const text = typed.current;
    if (!status || !settings || !text.trim()) return;
    setNotice(null);
    try {
      client.sendPrompt(id, text, settings, status.settings);
      sentAt.current = Date.now();
      setDraft('');
      // The reply and the prompt's state need the room.
      Keyboard.dismiss();
      follow();
    } catch {
      setNotice({
        text: 'This phone couldn’t save the prompt, so it wasn’t sent. Your text is still here.',
      });
    }
  }

  async function answer(requestId: string, value: Answer) {
    // It may have closed since the screen was drawn.
    if (!client.getState().open[id]?.status?.requests.some((r) => r.id === requestId)) {
      setNotice({
        text: 'Your answer didn’t count. The request was already answered or withdrawn.',
      });
      return;
    }
    if (value.kind === 'deny' && value.message !== undefined) {
      value = { kind: 'deny', message: typed.current };
    }
    const sent = client.answer(id, requestId, value);
    // A second tap, from before the button could show the first.
    if (!sent) return;
    setNotice(null);
    if (value.kind !== 'choices') {
      void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Medium);
    }
    const reply = await sent;
    report(reply, 'answer');
    if (reply.kind !== 'result') return;
    if (!reply.dropped) AccessibilityInfo.announceForAccessibility(TAKEN[value.kind]);
    if (value.kind === 'deny' && value.message) setDraft('');
  }

  async function stop(turn: string) {
    const sent = client.stopTurn(id, turn);
    if (!sent) return;
    setNotice(null);
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Heavy);
    report(await sent, 'stop');
  }

  function report(reply: ActReply, what: 'answer' | 'stop') {
    const text = replyNotice(reply, what);
    setNotice(text === null ? null : { text, good: reply.kind === 'result' });
  }

  function act(action: PromptAction, row: PromptRow) {
    if (action === 'discard') return client.discard(row.id);
    if (action === 'again') {
      if (!status || !settings) return;
      return void client.sendAgain(row.id, { settings, seen: status.settings });
    }
    addToDraft(row.text);
    client.discard(row.id);
  }

  // ----- organizing, if the computer has that part -----

  const organizes = offers(computer, 'organize');
  const reads = offers(computer, 'changes');
  /** The waiting prompt that an answer is still due for. */
  const [acting, setActing] = useState<string | null>(null);

  /** Behind what is typed. Written as a prompt, so it never answers a request. */
  function addToDraft(text: string) {
    setDraft([typed.current, text].filter(Boolean).join('\n'));
    replyTo.current = null;
  }

  // A prompt can come back long after it was asked for, also after a restart.
  useEffect(() => {
    for (const back of client.returned(id)) {
      addToDraft(back.text);
      client.received(id, back.id);
    }
  }, [state, id]);

  const organize = useCallback(
    async (what: Organize) => {
      setNotice(null);
      const text = organizeNotice(await client.organize(id, what), what.op);
      setNotice(text === null ? null : { text });
    },
    [id],
  );

  async function actOnQueue(action: PromptAction, { id: entry }: PromptRow) {
    // The row shows hidden characters written out. This is the text itself.
    const queue = client.getState().open[id]?.status?.queue.prompts;
    const text = queue?.find((prompt) => prompt.entry === entry)?.text;
    if (text === undefined) return;
    setActing(entry);
    if (action === 'edit') {
      setNotice(null);
      try {
        const message = organizeNotice(await client.takeBack(id, entry, text), 'take_back');
        setNotice(message === null ? null : { text: message });
      } catch {
        setNotice({ text: 'This phone couldn’t save the prompt, so it stays in the queue.' });
      }
    } else {
      await organize({ op: 'remove_queued', entry });
    }
    setActing(null);
  }

  function startFresh(turn: string) {
    Alert.alert(
      'Start fresh?',
      'The agent won’t remember this conversation. You can still read it here.',
      [
        { text: 'Cancel', style: 'cancel' },
        { text: 'Start fresh', onPress: () => void organize({ op: 'start_fresh', turn }) },
      ],
    );
  }

  // ----- drawing -----

  const header = useHeaderHeight();
  const insets = useSafeAreaInsets();
  const keyboard = useKeyboardHeight() > 0;
  const { fontScale } = useWindowDimensions();
  const queue = organizes ? queueRows(view, connected, acting) : [];
  const inQueue = new Set(queue.length ? status?.queue.prompts.map((prompt) => prompt.id) : []);
  const pending = promptRows(state.outbox, id, view, connected).filter(
    (row) => !inQueue.has(row.id),
  );
  const queued = organizes ? [] : otherQueued(state.outbox, view);
  const next = status?.queue.paused ? queue[0] : undefined;
  const gone = view?.error ?? null;
  const archived = thread?.archived || gone?.code === 'archived';
  const permissions = permissionNotes(status);
  const title = visible(thread?.title ?? 'Thread');
  const spaceName = visible(space?.name ?? '');
  const branch = visible(thread?.branch ?? '');
  /** Which computer, once there are several. */
  const on = computerNames(state.computers).get(computer?.key ?? '') ?? '';
  const home = [on, spaceName].filter(Boolean).join(' · ');
  const where = [home, thread && title].filter(Boolean).join(' · ');
  /** On its way to being up to date, which the heading says. */
  const coming = live || gone ? null : comingLabel(computer?.connection.phase ?? 'stopped');
  const word = thread ? stateLabel(status ?? thread) : '';
  const color = coming ? colors.link : thread && STATE_COLORS[status?.state ?? thread.state];
  const asks =
    status && (permissions.map((note) => note.text).join(', ') || PERMISSIONS.manual.label);
  const threadState = status?.state ?? thread?.state;
  const organizeActs = useMemo(
    () => (organizes && thread && threadState ? threadActs(thread, threadState) : []),
    [organizes, thread, threadState],
  );

  useLayoutEffect(() => {
    const heading = (
      <Heading title={title} space={home} word={coming ?? word} color={color} />
    );
    navigation.setOptions({
      title: Platform.OS === 'ios' ? '' : title,
      headerTitle: Platform.OS === 'ios' ? undefined : () => heading,
      headerBackVisible: true,
      unstable_headerLeftItems: () => [
        { type: 'custom', hidesSharedBackground: true, element: heading },
      ],
      ...headerActions([
        {
          label: 'About this thread',
          icon: ['ellipsis', 'ellipsis-horizontal'],
          menu: [
            ...organizeActs.map(({ label, what, busy }) => ({
              label,
              detail: busy ? 'Stop the agent first' : undefined,
              onPress:
                busy || !connected
                  ? undefined
                  : () => (what ? void organize(what) : navigation.navigate('Rename', { id })),
            })),
            ...(reads
              ? [{ label: 'Changes', onPress: () => navigation.navigate('Changes', { id }) }]
              : []),
            ...(branch
              ? [
                  {
                    label: 'Copy the branch name',
                    detail: branch,
                    onPress: () => void Clipboard.setStringAsync(branch),
                  },
                ]
              : []),
            { label: 'State', detail: word },
            ...(asks ? [{ label: 'Permissions', detail: asks }] : []),
            ...(spaceName ? [{ label: 'Space', detail: spaceName }] : []),
            ...(on ? [{ label: 'Computer', detail: on }] : []),
          ],
        },
        {
          label: 'New thread',
          icon: ['square.and.pencil', 'create-outline'],
          onPress: () => navigation.push('NewThread', { space: space?.id }),
        },
      ]),
    });
  }, [navigation, title, spaceName, on, branch, word, color, asks, coming, space?.id, organizeActs, connected, organize, reads, id]);

  return (
    <KeyboardAvoidingView behavior="padding" keyboardVerticalOffset={header} style={styles.screen}>
      <View style={styles.notices}>
        <ConnectionStrip
          line={live || gone ? null : connectionLine(computer, state.connect, Date.now())}
          patient={!!coming}
          retry={() => client.retry(computer?.key)}
          account={() => navigation.navigate('Account')}
        />
        {status?.error ? <Notice text={visible(status.error)} tone="warning" /> : null}
        {gone && !archived ? (
          <Notice
            text={gone.code === 'not_found' ? 'This thread is gone.' : visible(gone.message)}
            tone="warning"
          />
        ) : null}
      </View>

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
            <Icon name="chevron-down" size={20} color={colors.text} />
          </Pressable>
        )}
      </View>

      <View style={[styles.bottom, { paddingBottom: keyboard ? 8 : insets.bottom + 4 }]}>
        {lost ? <Notice text={lostNotice(lost)} tone="warning" /> : null}
        {notice ? (
          <Notice text={notice.text} tone={notice.good ? 'plain' : 'warning'}>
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
            live={view?.statusLive ?? false}
            sending={answering}
            reason={reason}
            answer={(value) => void answer(request.id, value)}
          />
        ) : null}
        {/* Typing under an open request, there is no room for both. */}
        {next && !(keyboard && request) ? (
          <Notice text={pausedText(queue.length)}>
            <Button
              label="Resume"
              tone="quiet"
              disabled={!connected || !live || acting !== null || isRunning(status!.state)}
              onPress={() => void organize({ op: 'resume_queue', entry: next.id })}
              style={styles.inNotice}
            />
          </Notice>
        ) : null}
        {(pending.length || queued.length || queue.length) && !(keyboard && request) ? (
          // The newest is at the bottom, so that is what shows.
          <ScrollView
            ref={waiting}
            // Of a paused queue the first counts, because Resume starts it.
            onContentSizeChange={() => {
              if (!next) waiting.current?.scrollToEnd({ animated: false });
            }}
            style={{ maxHeight: 150 * Math.min(fontScale, 1.6), flexGrow: 0 }}
          >
            <View style={styles.pending}>
              {queued.map((prompt, i) => (
                <View key={prompt.id ?? i} style={styles.queued}>
                  <Text style={[type.small, styles.bold]}>
                    {status?.queue.paused ? 'Queued, paused on your computer' : 'Queued'}
                  </Text>
                  {prompt.text ? (
                    <Text numberOfLines={2} style={type.body}>
                      {visible(prompt.text)}
                    </Text>
                  ) : null}
                  {prompt.pictures ? (
                    <Text style={type.small}>{picturesNote(prompt.pictures)}</Text>
                  ) : null}
                </View>
              ))}
              {queue.map((row) => (
                <PromptCard key={row.id} row={row} act={(what) => void actOnQueue(what, row)} />
              ))}
              {pending.map((row) => (
                <PromptCard key={row.id} row={row} act={act} />
              ))}
            </View>
          </ScrollView>
        ) : null}

        {organizes && status?.lost_session !== undefined && !archived ? (
          <Notice text="The agent can’t go on from this conversation.">
            <Button
              label="Start fresh"
              tone="quiet"
              disabled={!connected || !live}
              onPress={() => startFresh(status.lost_session!)}
              style={styles.inNotice}
            />
          </Notice>
        ) : null}

        {archived && organizes ? (
          <Notice text="This thread is archived. Restore it to continue.">
            <Button
              label="Restore"
              tone="quiet"
              disabled={!connected}
              onPress={() => void organize({ op: 'set_archived', archived: false })}
              style={styles.inNotice}
            />
          </Notice>
        ) : archived ? (
          <Notice text="This thread is archived. Restore it on your computer to continue." />
        ) : (
          <>
            {permissions.length ? (
              <View style={styles.permissions}>
                {permissions.map((note) => (
                  <View key={note.text} style={styles.permission}>
                    <Icon
                      name={note.bypass ? 'warning-outline' : 'shield-checkmark-outline'}
                      size={14}
                      color={note.bypass ? colors.warning : colors.muted}
                    />
                    <Text
                      maxFontSizeMultiplier={CHROME_SCALE}
                      style={[type.small, styles.bold, note.bypass && { color: colors.warning }]}
                    >
                      {note.text}
                    </Text>
                  </View>
                ))}
              </View>
            ) : null}
            <Composer
              text={draft}
              write={setDraft}
              placeholder={running ? 'Queue a prompt' : 'Ask the agent'}
              groups={groups}
              settings={settings}
              changeModel={() => {
                if (!settings || !computer) return;
                refresh();
                navigation.navigate('Model', { from: route.key, settings, computer: computer.key });
              }}
              send={{
                label: running ? 'Queue' : 'Send',
                disabled: !connected || !settings,
                press: send,
              }}
            >
              {running ? (
                <IconButton
                  label={stopping ? 'Stopping' : 'Stop the turn'}
                  icon="stop"
                  size={16}
                  color={colors.danger}
                  back={colors.dangerBack}
                  disabled={stopping || !live}
                  onPressIn={() => (stopTarget.current = running.id)}
                  onPress={() => {
                    // A screen reader presses without a finger going down.
                    const turn = stopTarget.current ?? running.id;
                    stopTarget.current = null;
                    // Stop takes the place of Queue once the text is gone.
                    if (Date.now() - sentAt.current >= ARM_MS) void stop(turn);
                  }}
                />
              ) : null}
            </Composer>
          </>
        )}
      </View>
    </KeyboardAvoidingView>
  );
}

/** The thread's name beside the back button, and below it how it is and where. */
function Heading({
  title,
  space,
  word,
  color,
}: {
  title: string;
  space: string;
  word: string;
  color: string | undefined;
}) {
  const { width } = useWindowDimensions();
  return (
    <View
      accessible
      accessibilityRole="header"
      accessibilityLabel={[title, word, space].filter(Boolean).join(', ')}
      // The bar gives this what it asks for, so leave room for the buttons.
      style={{ width: width - 224 }}
    >
      <Text maxFontSizeMultiplier={1.2} numberOfLines={1} style={styles.title}>
        {title}
      </Text>
      <Text maxFontSizeMultiplier={1.2} numberOfLines={1} style={styles.subtitle}>
        <Text style={{ color, fontWeight: '600' }}>{word}</Text>
        {space ? ` · ${space}` : ''}
      </Text>
    </View>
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
  waiting,
  toggle,
  copy,
}: {
  row: Row;
  open: boolean;
  /** The running turn has stopped to ask. */
  waiting: boolean;
  toggle: (key: string) => void;
  copy: (turn: string, what: 'prompt' | 'reply') => void;
}) {
  switch (row.type) {
    case 'prompt':
      return (
        <Pressable
          accessibilityLabel={['You:', row.text, picturesNote(row.pictures)]
            .filter(Boolean)
            .join(' ')}
          accessibilityHint="Hold to copy"
          accessibilityActions={[{ name: 'copy', label: 'Copy' }]}
          onAccessibilityAction={() => copy(row.turn, 'prompt')}
          onLongPress={() => copy(row.turn, 'prompt')}
          style={styles.prompt}
        >
          {row.text ? <Text style={type.body}>{row.text}</Text> : null}
          {row.pictures ? <Text style={type.small}>{picturesNote(row.pictures)}</Text> : null}
        </Pressable>
      );
    case 'block':
      return (
        <View style={styles.row}>
          <MarkdownBlock raw={row.raw} />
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
          <View style={[styles.end, row.state === 'completed' && styles.iconOnly]}>
            {busy ? <ActivityIndicator size="small" color={color} style={styles.busy} /> : null}
            {/* A reply that ended well needs no word. */}
            {row.state === 'completed' ? null : (
              <Text style={[type.small, styles.bold, { color }]}>{label}</Text>
            )}
            {busy || row.state === 'queued' ? null : (
              <IconButton
                label="Copy the reply"
                icon="copy-outline"
                size={16}
                onPress={() => copy(row.turn, 'reply')}
              />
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
  const summary = visible(item.kind === 'thinking' ? item.text : item.input);
  const busy = item.state === 'running' || item.state === 'streaming';
  const icon: IconName =
    item.state === 'failed'
      ? 'alert-circle-outline'
      : item.kind === 'thinking'
        ? 'sparkles-outline'
        : 'terminal-outline';
  const result = {
    running: 'Running',
    done: item.kind === 'tool' ? 'Done' : '',
    failed: 'Failed',
    aborted: 'Cut off',
    streaming: '…',
  }[item.state];
  const color = item.state === 'failed' ? colors.danger : colors.muted;
  return (
    <View style={styles.row}>
      <View>
        <Pressable
          accessibilityRole="button"
          accessibilityState={{ expanded: open }}
          accessibilityLabel={`${title} ${item.kind === 'tool' ? summary : ''} ${result}`}
          onPress={toggle}
          style={({ pressed }) => [styles.foldHead, pressed && { opacity: 0.6 }]}
        >
          {busy ? (
            <ActivityIndicator size="small" color={colors.muted} style={styles.busy} />
          ) : (
            <Icon name={icon} size={15} color={color} />
          )}
          <Text numberOfLines={1} style={[styles.foldTitle, { color }]}>
            <Text style={styles.foldName}>{title}</Text>
            {summary ? `  ${summary}` : ''}
          </Text>
          {item.state === 'failed' || item.state === 'aborted' ? (
            <Text style={[type.small, { color }]}>{result}</Text>
          ) : null}
          <Icon name={open ? 'chevron-down' : 'chevron-forward'} size={14} />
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
  title: { fontSize: 17, lineHeight: 21, fontWeight: '700', color: colors.text },
  subtitle: { fontSize: 12, lineHeight: 16, color: colors.muted },
  notices: { gap: 8, paddingHorizontal: 12 },
  list: { flex: 1, flexShrink: 1, minHeight: 60 },
  squeezed: { minHeight: 0 },
  listContent: { paddingVertical: 8 },
  earlier: { minHeight: 44 },
  middle: { flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 },
  center: { textAlign: 'center' },
  jump: {
    position: 'absolute',
    alignSelf: 'center',
    bottom: 10,
    width: 44,
    height: 44,
    borderRadius: 22,
    alignItems: 'center',
    justifyContent: 'center',
    backgroundColor: colors.floating,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff2e',
  },
  row: { paddingHorizontal: 18 },
  prompt: {
    alignSelf: 'flex-end',
    maxWidth: '82%',
    marginHorizontal: 14,
    marginTop: 18,
    marginBottom: 10,
    paddingHorizontal: 16,
    paddingVertical: 12,
    borderRadius: 24,
    backgroundColor: colors.raised,
  },
  /** Its icon, not its edge, lines up with the text. */
  iconOnly: { marginLeft: -9 },
  end: { flexDirection: 'row', alignItems: 'center', gap: 6, minHeight: 40 },
  busy: { width: 16, height: 16, transform: [{ scale: 0.7 }] },
  foldHead: { minHeight: 40, flexDirection: 'row', alignItems: 'center', gap: 8 },
  foldTitle: { flex: 1, fontSize: 14, lineHeight: 20 },
  foldName: { fontWeight: '600' },
  foldBody: {
    gap: 8,
    padding: 14,
    marginBottom: 6,
    borderRadius: 14,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    backgroundColor: colors.code,
  },
  bottom: { flexShrink: 1, gap: 8, paddingHorizontal: 12, paddingTop: 6 },
  pending: { gap: 8 },
  inNotice: { marginVertical: -8, marginRight: -8, paddingHorizontal: 10 },
  queued: { borderRadius: 18, padding: 14, gap: 4, backgroundColor: colors.raised },
  bold: { fontWeight: '600' },
  permissions: { flexDirection: 'row', flexWrap: 'wrap', columnGap: 16, rowGap: 2, paddingHorizontal: 14 },
  permission: { flexDirection: 'row', alignItems: 'center', gap: 6 },
});
