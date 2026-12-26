// `#main-chat` or one task: its posts, the questions in them, and a composer.

import { useHeaderHeight } from '@react-navigation/elements';
import { useIsFocused } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import * as Clipboard from 'expo-clipboard';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  ActionSheetIOS,
  ActivityIndicator,
  FlatList,
  Keyboard,
  KeyboardAvoidingView,
  Platform,
  ScrollView,
  StyleSheet,
  Text,
  View,
  type FlatListInstance,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { placeKey } from '../boards.ts';
import { visible, type PromptAction, type PromptRow } from '../present.ts';
import {
  closedText, doing, mainState, nameOf, pendingPosts, postLines, REACTIONS,
} from '../present-boards.ts';
import { computerFor, computerNames, connectionLine, isConnected } from '../present-connect.ts';
import { LIMITS, type Post, type PostMark } from '../protocol.ts';
import { Avatar } from '../ui/Agent.tsx';
import { Button, ConnectionStrip, IconButton, JumpButton, Notice } from '../ui/common.tsx';
import { Composer } from '../ui/Composer.tsx';
import {
  client,
  useAppActive,
  useClient,
  useKeyboardHeight,
  useMinute,
  useReduceMotion,
} from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { BoardPost, QuoteLine, type Quote } from './BoardPost.tsx';
import { Dot } from './MainChat.tsx';
import { PromptCard } from './Prompts.tsx';
import type { Routes } from './routes.ts';

const NO_POSTS: Post[] = [];

export function ChannelScreen({ navigation, route }: NativeStackScreenProps<Routes, 'Channel'>) {
  const { space, task: taskId, post: wanted } = route.params;
  const key = placeKey(space, taskId);
  const state = useClient();
  const computer = computerFor(state, space);
  const connected = isConnected(computer);
  const support = computer?.features.includes('board_actions') ?? false;
  const view = state.places[key];
  const board = state.boards.find((one) => one.space === space);
  const task = board?.tasks.find((one) => one.id === taskId);
  const posts = view?.posts ?? NO_POSTS;
  const live = view?.live ?? false;
  const now = useMinute();
  const reduceMotion = useReduceMotion();

  useEffect(() => client.openPlace(space, taskId), [space, taskId]);

  // ----- what the person has seen -----

  const focused = useIsFocused();
  const active = useAppActive();
  const [away, setAway] = useState(false);
  // What arrives while they read further up has not been on the screen.
  const looking = focused && active && live && !away;
  useEffect(() => {
    if (looking) client.seePlace(space, taskId);
  }, [looking, board, space, taskId]);

  // ----- the list, whose first line is the newest -----

  const username = board?.username ?? '';
  const lines = useMemo(
    () => postLines(posts, username, taskId === undefined ? undefined : task, now).reverse(),
    // The task is needed for its name only.
    [posts, username, taskId, task?.by.name, now],
  );
  const list = useRef<FlatListInstance>(null);
  const [loading, setLoading] = useState(false);
  const toNewest = () => list.current?.scrollToOffset({ offset: 0, animated: !reduceMotion });

  function loadEarlier() {
    if (loading || !connected || !view?.earlier) return;
    setLoading(true);
    void client.loadEarlierPosts(space, taskId).finally(() => setLoading(false));
  }

  // The post that a tap was about. It may be some pages up.
  const shown = useRef<number | undefined>(undefined);
  /** The oldest post when a page was last asked for. If it stays, nothing came. */
  const askedFrom = useRef<number | undefined>(undefined);
  const latest = useRef(lines);
  latest.current = lines;
  /** Looks for it each time, because the list may have become shorter meanwhile. */
  function scrollToWanted() {
    const index = latest.current.findIndex((line) => line.key === `${wanted}`);
    // The newest is where the list starts.
    if (index > 0) list.current?.scrollToIndex({ index, animated: false, viewPosition: 0.5 });
  }
  useEffect(() => {
    if (wanted === undefined || shown.current === wanted || !live) return;
    if (lines.some((line) => line.key === `${wanted}`)) {
      shown.current = wanted;
      scrollToWanted();
    } else if (!loading && (posts[0]?.id ?? 0) > wanted && askedFrom.current !== posts[0]?.id) {
      askedFrom.current = posts[0]?.id;
      loadEarlier();
    }
  }, [wanted, live, lines, loading]);

  // ----- the composer -----

  const [draft, setDraftText] = useState(() => client.draft(key));
  const typed = useRef(draft);
  const [notice, setNotice] = useState<string | null>(null);
  const [reply, setReply] = useState<Post | null>(null);
  const [showPins, setShowPins] = useState(false);
  const pinned = useMemo(() => posts.filter((post) => post.details?.pinned && !post.removed), [posts]);
  function setDraft(text: string) {
    typed.current = text;
    setDraftText(text);
    client.setDraft(key, text);
  }

  function send() {
    const text = typed.current.trim();
    if (!text) return;
    if (new TextEncoder().encode(text).length > LIMITS.postBytes) {
      return setNotice('This is too long for one post. Make it shorter, or send it in parts.');
    }
    setNotice(null);
    try {
      const id = client.sendPost(space, taskId, text, reply?.id);
      if (!id) return setNotice('The computer does not support replies here. Your text is still in the box.');
      setDraft('');
      setReply(null);
      Keyboard.dismiss();
      toNewest();
    } catch {
      setNotice('This phone couldn’t save the post, so it wasn’t sent. Your text is still here.');
    }
  }

  function act(action: PromptAction, row: PromptRow) {
    if (action === 'again') return void client.sendAgain(row.id);
    if (action === 'edit') setDraft([typed.current, row.text].filter(Boolean).join('\n'));
    client.discard(row.id);
  }

  async function mark(change: PostMark) {
    const result = await client.markPost(space, change);
    if (result.kind === 'result') return;
    setNotice(result.kind === 'error' ? visible(result.error.message)
      : result.kind === 'lost' ? 'The connection dropped. The change may have arrived.'
      : 'This computer is offline or does not support this change.');
  }

  function openQuote(quote: Quote) {
    setShowPins(false);
    if (quote.task === taskId || posts.some((post) => post.id === quote.id)) {
      if (wanted === quote.id) scrollToWanted();
      else navigation.setParams({ post: quote.id });
    } else {
      navigation.push('Channel', { space, task: quote.task, post: quote.id });
    }
  }

  function openActions(post: Post) {
    if (Platform.OS !== 'ios' || post.removed) return;
    const choices: [string, () => void][] = [];
    if (support && connected) {
      choices.push(['React', () => {
        const selected = new Set(post.details?.reactions);
        ActionSheetIOS.showActionSheetWithOptions({
          options: [...REACTIONS.map((emoji) => selected.has(emoji) ? `Remove ${emoji}` : emoji), 'Cancel'],
          cancelButtonIndex: REACTIONS.length, userInterfaceStyle: 'dark',
        }, (index) => {
          const emoji = REACTIONS[index];
          if (emoji) void mark({ op: 'react', post: post.id, emoji, on: !selected.has(emoji) });
        });
      }]);
      if (!closed) choices.push(['Reply', () => setReply(post)]);
    }
    choices.push(['Copy text', () => void Clipboard.setStringAsync(
      post.kind === 'task' && taskId === undefined ? post.title : post.text,
    )]);
    if (support && connected) {
      const on = !post.details?.pinned;
      choices.push([on ? 'Pin post' : 'Unpin post', () => void mark({ op: 'pin_post', post: post.id, on })]);
    }
    let remove: number | undefined;
    if (support && connected && post.by.kind === 'user') {
      remove = choices.length;
      choices.push(['Remove post', () => void mark({ op: 'remove_post', post: post.id })]);
    }
    ActionSheetIOS.showActionSheetWithOptions({
      options: [...choices.map(([label]) => label), 'Cancel'],
      cancelButtonIndex: choices.length,
      destructiveButtonIndex: remove,
      userInterfaceStyle: 'dark',
    }, (index) => choices[index]?.[1]());
  }

  // ----- drawing -----

  const header = useHeaderHeight();
  const insets = useSafeAreaInsets();
  const keyboard = useKeyboardHeight() > 0;
  const pending = pendingPosts(state.outbox, space, taskId, connected);
  const spaceName = visible(state.spaces.find((one) => one.id === space)?.name ?? '');
  const on = computerNames(state.computers).get(computer?.key ?? '');
  const where = [on, spaceName].filter(Boolean).join(' · ');
  const title = taskId === undefined ? '# main-chat' : visible(task?.title ?? 'Task');
  const closed = closedText(task);
  const gone = view?.error ?? null;

  useLayoutEffect(() => {
    navigation.setOptions({
      title,
      headerRight: support || pinned.length ? () => (
        <IconButton label={pinned.length ? 'Show pinned posts' : 'Pinned posts'} icon="pin-outline"
          onPress={() => setShowPins((open) => !open)} />
      ) : undefined,
      headerTitle: () => (
        <View accessible accessibilityRole="header" style={styles.heading}>
          <Text maxFontSizeMultiplier={1.2} numberOfLines={1} style={styles.title}>
            {title}
          </Text>
          <Text maxFontSizeMultiplier={1.2} numberOfLines={1} style={styles.subtitle}>
            {where}
          </Text>
        </View>
      ),
    });
  }, [navigation, title, where, support, pinned.length]);

  const openThread = (id: string) => navigation.navigate('Thread', { id });
  const agent = taskId === undefined ? board?.main : task;
  return (
    <KeyboardAvoidingView behavior="padding" keyboardVerticalOffset={header} style={styles.screen}>
      {agent && board ? (
        <View style={styles.bar}>
          <Avatar by={agent.by} size={32} />
          <View accessible style={styles.grow}>
            <Text maxFontSizeMultiplier={CHROME_SCALE} numberOfLines={1} style={type.title}>
              {nameOf(agent.by)}
            </Text>
            <View style={styles.line}>
              {task ? <Dot task={task} /> : null}
              <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>
                {task ? doing(task) : mainState(board)}
              </Text>
              {task?.branch ? (
                <Text
                  maxFontSizeMultiplier={CHROME_SCALE}
                  numberOfLines={1}
                  ellipsizeMode="head"
                  style={[type.small, styles.grow]}
                >
                  {visible(task.branch)}
                </Text>
              ) : null}
            </View>
          </View>
          {agent.thread ? (
            <Button
              label="Open chat"
              hint="Shows what this agent does"
              onPress={() => openThread(agent.thread!)}
              style={styles.openChat}
            />
          ) : null}
        </View>
      ) : null}
      <View style={styles.notices}>
        <ConnectionStrip
          line={live || gone ? null : connectionLine(computer, state.connect, Date.now())}
          patient={connected || computer?.connection.phase === 'connecting'}
          retry={() => client.retry(computer?.key)}
          account={() => navigation.navigate('Account')}
        />
        {gone ? <Notice text={visible(gone.message)} tone="warning" /> : null}
      </View>

      {showPins ? (
        <ScrollView style={styles.pins}>
          <Text style={styles.pinsTitle}>Pinned posts</Text>
          {pinned.length ? pinned.map((post) => (
            <QuoteLine key={post.id} pin quote={post} open={() => openQuote(post)} />
          )) : <Text style={type.small}>No pinned posts in the loaded messages.</Text>}
        </ScrollView>
      ) : null}
      {lines.length ? (
        <View style={styles.grow}>
          <FlatList
            ref={list}
            inverted
            style={styles.grow}
            data={lines}
            keyExtractor={(line) => line.key}
            renderItem={({ item }) => (
              <BoardPost
                line={item}
                marked={item.key === `${wanted}`}
                board={board}
                acts={state.acts}
                connected={connected}
                support={support}
                inThread={taskId !== undefined}
                openActions={openActions}
                openQuote={openQuote}
                mark={(change) => void mark(change)}
                openTask={(id) => navigation.push('Channel', { space, task: id })}
              />
            )}
            // Reading further up, a new post must not move the text.
            maintainVisibleContentPosition={{ minIndexForVisible: 0, autoscrollToTopThreshold: 80 }}
            onScrollToIndexFailed={({ index, averageItemLength }) => {
              // Rows that far up were never measured. Go near, then try again.
              list.current?.scrollToOffset({ offset: index * averageItemLength, animated: false });
              setTimeout(scrollToWanted, 100);
            }}
            onScroll={({ nativeEvent }) => setAway(nativeEvent.contentOffset.y > 600)}
            scrollEventThrottle={100}
            onEndReached={loadEarlier}
            onEndReachedThreshold={0.5}
            keyboardDismissMode="interactive"
            keyboardShouldPersistTaps="handled"
            contentContainerStyle={styles.listContent}
            ListFooterComponent={
              loading ? <ActivityIndicator color={colors.muted} style={styles.earlier} /> : undefined
            }
          />
          {away ? <JumpButton label="Jump to the newest post" press={toNewest} /> : null}
        </View>
      ) : (
        <View style={styles.middle}>
          {live ? (
            <Text style={[type.small, styles.center]}>
              {taskId === undefined
                ? 'Nothing here yet. Write what you want done.'
                : 'Nothing here yet.'}
            </Text>
          ) : gone ? null : connected ? (
            <ActivityIndicator color={colors.text} />
          ) : (
            <Text style={[type.small, styles.center]}>
              The posts show up once your computer is connected.
            </Text>
          )}
        </View>
      )}

      <View style={[styles.bottom, { paddingBottom: keyboard ? 8 : insets.bottom + 4 }]}>
        {taskId === undefined && board?.paused ? (
          <Notice text="Paused. No agent starts a turn until you write something." />
        ) : null}
        {notice ? (
          <Notice text={notice} tone="warning">
            <Button label="OK" tone="quiet" onPress={() => setNotice(null)} />
          </Notice>
        ) : null}
        {pending.length ? (
          <ScrollView style={styles.pending} contentContainerStyle={styles.cards}>
            {pending.map((row) => (
              <PromptCard key={row.id} what="post" row={row} act={act} />
            ))}
          </ScrollView>
        ) : null}
        {reply && !closed ? (
          <View style={styles.reply}>
            <Text numberOfLines={1} style={[type.label, styles.grow]}>Replying to {nameOf(reply.by)}</Text>
            <IconButton label="Cancel reply" icon="close" onPress={() => setReply(null)} />
          </View>
        ) : null}
        {closed ? (
          <Notice text={closed} />
        ) : (
          <Composer
            label="Message"
            text={draft}
            write={setDraft}
            placeholder={agent ? `Message ${nameOf(agent.by)}` : 'Message'}
            send={{ label: 'Send', disabled: !connected || !board || !!gone, press: send }}
          />
        )}
      </View>
    </KeyboardAvoidingView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: '#1b1b1f' },
  grow: { flex: 1 },
  center: { textAlign: 'center' },
  heading: { alignItems: 'center', maxWidth: 260 },
  title: { fontSize: 17, lineHeight: 21, fontWeight: '700', color: colors.text },
  subtitle: { fontSize: 12, lineHeight: 16, color: colors.muted },
  bar: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingHorizontal: 16,
    paddingVertical: 8,
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
  },
  openChat: { minHeight: 36, paddingVertical: 4, paddingHorizontal: 14 },
  line: { flexDirection: 'row', alignItems: 'center', gap: 6 },
  notices: { gap: 8, paddingHorizontal: 12 },
  listContent: { paddingVertical: 8 },
  earlier: { minHeight: 44 },
  middle: { flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24 },
  reply: { flexDirection: 'row', alignItems: 'center', paddingLeft: 6, gap: 8 },
  pins: { maxHeight: 176, flexGrow: 0, backgroundColor: '#26262c', paddingHorizontal: 16 },
  pinsTitle: { ...type.title, paddingVertical: 8 },
  bottom: { gap: 8, paddingHorizontal: 12, paddingTop: 6 },
  pending: { maxHeight: 220, flexGrow: 0 },
  cards: { gap: 8 },
});
