// `#main-chat` or one task: its posts, the questions in them, and a composer.

import { useHeaderHeight } from '@react-navigation/elements';
import { useIsFocused } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  ActivityIndicator,
  FlatList,
  Keyboard,
  KeyboardAvoidingView,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
  type FlatListInstance,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { placeKey } from '../boards.ts';
import type { ClientState } from '../client.ts';
import { visible, type PromptAction, type PromptRow } from '../present.ts';
import {
  answering,
  closedText,
  doing,
  mainState,
  movedTo,
  nameOf,
  pendingPosts,
  postBlocks,
  postLines,
  replies,
  TASK_STATES,
  type Answering,
  type PostLine,
} from '../present-boards.ts';
import { computerFor, computerNames, connectionLine, isConnected } from '../present-connect.ts';
import { LIMITS, type BoardTask, type Post } from '../protocol.ts';
import { Avatar } from '../ui/Agent.tsx';
import { Choices } from '../ui/Choices.tsx';
import { Button, ConnectionStrip, JumpButton, Notice } from '../ui/common.tsx';
import { Composer } from '../ui/Composer.tsx';
import { Icon } from '../ui/Icon.tsx';
import { MarkdownBlock } from '../ui/Markdown.tsx';
import {
  client,
  useAppActive,
  useClient,
  useKeyboardHeight,
  useMinute,
  useReduceMotion,
} from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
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
      client.sendPost(space, taskId, text);
      setDraft('');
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
  }, [navigation, title, where]);

  const openThread = (id: string) => navigation.navigate('Thread', { id });
  const agent = taskId === undefined ? board?.main : task;
  return (
    <KeyboardAvoidingView behavior="padding" keyboardVerticalOffset={header} style={styles.screen}>
      {agent && board ? (
        <View style={styles.bar}>
          <Avatar by={agent.by} size={32} />
          <View accessible style={styles.grow}>
            <Text maxFontSizeMultiplier={CHROME_SCALE} numberOfLines={1} style={styles.name}>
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

      {lines.length ? (
        <View style={styles.grow}>
          <FlatList
            ref={list}
            inverted
            style={styles.grow}
            data={lines}
            keyExtractor={(line) => line.key}
            renderItem={({ item }) => (
              <Line
                line={item}
                marked={item.key === `${wanted}`}
                board={board}
                acts={state.acts}
                connected={connected}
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

type LineProps = {
  line: PostLine;
  /** A tap on an alert was about it. */
  marked: boolean;
  board: ClientState['boards'][number] | undefined;
  acts: ClientState['acts'];
  connected: boolean;
  openTask: (id: number) => void;
};

function Line({ line, marked, board, acts, connected, openTask }: LineProps) {
  if (line.type === 'day') {
    return (
      <View accessible accessibilityRole="header" style={styles.day}>
        <View style={styles.rule} />
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.dayText}>
          {line.label}
        </Text>
        <View style={styles.rule} />
      </View>
    );
  }
  if (line.type === 'note') return <Text style={styles.note}>{line.text}</Text>;
  if (line.type === 'prompt') {
    return (
      <View style={styles.prompt}>
        <Text style={[type.small, styles.bold]}>{line.heading}</Text>
        <Body post={line.post} whole />
      </View>
    );
  }
  const { post, joined, time, forYou } = line;
  const standing: Answering | null =
    post.kind === 'question' ? answering(post.id, post.choice, board, acts) : null;
  return (
    <View style={[styles.post, joined && styles.joined, (forYou || marked) && styles.forYou]}>
      <View style={styles.side}>{joined ? null : <Avatar by={post.by} />}</View>
      <View style={styles.grow}>
        {joined ? null : (
          <View accessible style={styles.head}>
            <Text style={styles.name}>
              {nameOf(post.by)}
            </Text>
            <Text style={styles.time}>{time}</Text>
            {post.kind === 'state' ? (
              <Text style={[styles.time, styles.bold, { color: TASK_STATES[post.state].color }]}>
                {movedTo(post.state)}
              </Text>
            ) : null}
          </View>
        )}
        {post.removed ? (
          <Text style={[type.small, styles.removed]}>You removed this post.</Text>
        ) : post.kind === 'task' ? (
          <TaskCard
            title={post.title}
            task={board?.tasks.find((one) => one.id === post.task)}
            open={() => openTask(post.task)}
          />
        ) : (
          <Body post={post} />
        )}
        {post.kind === 'question' && standing && !post.removed ? (
          <Choices
            key={post.id}
            space={board?.space ?? ''}
            question={post.id}
            options={post.options}
            standing={standing}
            connected={connected && !!board}
          />
        ) : null}
      </View>
    </View>
  );
}

/** The text of a post. A long one shows its start, unless `whole` asks for all of it. */
const Body = memo(function Body({ post, whole = false }: { post: Post; whole?: boolean }) {
  const [all, setAll] = useState(whole);
  const { raws, start } = useMemo(() => postBlocks(post.by, post.text), [post]);
  return (
    <>
      {(all ? raws : raws.slice(0, start)).map((raw, at) => (
        <MarkdownBlock key={at} raw={raw} />
      ))}
      {raws.length > start && !whole ? (
        <Button
          label={all ? 'Show less' : 'Show more'}
          tone="quiet"
          onPress={() => setAll(!all)}
          style={styles.more}
        />
      ) : null}
    </>
  );
});

function TaskCard({
  title,
  task,
  open,
}: {
  title: string;
  task: BoardTask | undefined;
  open: () => void;
}) {
  const shown = visible(task?.title ?? title);
  const word = task ? doing(task) : '';
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={['Task', shown, task && nameOf(task.by), word, task && replies(task.replies)]
        .filter(Boolean)
        .join(', ')}
      onPress={open}
      style={({ pressed }) => [styles.task, pressed && { backgroundColor: colors.chosen }]}
    >
      <Text numberOfLines={2} style={[type.label, styles.bold]}>
        {shown}
      </Text>
      {task ? (
        <View style={styles.line}>
          <Avatar by={task.by} size={20} />
          <Text numberOfLines={1} style={[type.small, styles.who]}>
            {nameOf(task.by)}
          </Text>
          <Dot task={task} />
          <Text numberOfLines={1} style={type.small}>
            {word}
          </Text>
        </View>
      ) : null}
      <View style={styles.line}>
        <Text style={[type.small, styles.replies]}>{task ? replies(task.replies) : 'Open'}</Text>
        <Icon name="chevron-forward" size={13} color={colors.link} />
      </View>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  grow: { flex: 1 },
  bold: { fontWeight: '600' },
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
  day: { flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 16, paddingVertical: 12 },
  rule: { flex: 1, height: StyleSheet.hairlineWidth, backgroundColor: '#ffffff26' },
  dayText: { ...type.small, fontWeight: '600' },
  note: { ...type.small, paddingLeft: 62, paddingRight: 16, paddingVertical: 5 },
  prompt: {
    marginHorizontal: 16,
    marginVertical: 8,
    paddingLeft: 12,
    borderLeftWidth: 3,
    borderColor: colors.tint,
  },
  post: {
    flexDirection: 'row',
    gap: 10,
    paddingLeft: 16,
    paddingRight: 16,
    paddingTop: 10,
    paddingBottom: 2,
  },
  joined: { paddingTop: 0 },
  forYou: { backgroundColor: '#ffcc8114' },
  side: { width: 36, paddingTop: 2 },
  /** With large text the time goes below the name, which is never cut. */
  head: { flexDirection: 'row', flexWrap: 'wrap', alignItems: 'baseline', columnGap: 8 },
  name: { flexShrink: 1, fontSize: 15, lineHeight: 20, fontWeight: '700', color: colors.text },
  time: { fontSize: 12, lineHeight: 18, color: colors.muted },
  removed: { fontStyle: 'italic', paddingVertical: 4 },
  more: { alignSelf: 'flex-start', paddingHorizontal: 0, minHeight: 36, paddingVertical: 4 },
  task: {
    gap: 6,
    marginVertical: 6,
    padding: 14,
    borderRadius: 18,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    backgroundColor: colors.raised,
  },
  who: { flexShrink: 1, color: colors.text, fontWeight: '600' },
  replies: { color: colors.link, fontWeight: '600' },
  bottom: { gap: 8, paddingHorizontal: 12, paddingTop: 6 },
  pending: { maxHeight: 220, flexGrow: 0 },
  cards: { gap: 8 },
});
