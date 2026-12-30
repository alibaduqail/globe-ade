// The first tab: the message board of one space. What needs the user is on
// top, then `#main-chat`, then the tasks.

import type { NativeBottomTabScreenProps } from '@react-navigation/bottom-tabs/unstable';
import type { CompositeScreenProps } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useLayoutEffect, useState, type ReactNode } from 'react';
import { ActivityIndicator, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import { computerOf } from '../client.ts';
import { visible } from '../present.ts';
import {
  answering,
  badge,
  doing,
  isLong,
  isOpen,
  mainState,
  nameOf,
  needs,
  plain,
  replies,
  whenLabel,
  TASK_STATES,
  type Need,
} from '../present-boards.ts';
import { computerFor, computerNames, isConnected, listLine } from '../present-connect.ts';
import { offers } from '../present-organize.ts';
import type { Author, Board, BoardTask, Space } from '../protocol.ts';
import { Avatar } from '../ui/Agent.tsx';
import { Choices } from '../ui/Choices.tsx';
import { Button, ConnectionStrip, SpaceBadge } from '../ui/common.tsx';
import { pageTitle } from '../ui/header.tsx';
import { Icon } from '../ui/Icon.tsx';
import { client, useClient, useMinute } from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import type { HomeTabs, Routes } from './routes.ts';

type Props = CompositeScreenProps<
  NativeBottomTabScreenProps<HomeTabs, 'MainChat'>,
  NativeStackScreenProps<Routes>
>;

type Open = { task?: number; post?: number };

export function MainChatScreen({ navigation, route }: Props) {
  const state = useClient();
  const { boards, seen, spaces, computers } = state;
  const now = useMinute();
  // The space that needs the user, when the app opens. It doesn't change under a finger.
  const [first] = useState(() => boards.find((one) => needs(one, seen).length > 0)?.space);
  const board =
    boards.find(({ space }) => space === route.params?.space) ??
    boards.find(({ space }) => space === first) ??
    boards[0];

  useLayoutEffect(() => navigation.setOptions(pageTitle('Main Chat')), [navigation]);

  const names = computerNames(computers);
  const spaceOf = (id: string) => spaces.find((one) => one.id === id);
  return (
    <ScrollView
      style={styles.screen}
      contentInsetAdjustmentBehavior="automatic"
      contentContainerStyle={styles.content}
    >
      <View style={styles.strip}>
        <ConnectionStrip
          line={listLine(state, now)}
          retry={client.retry}
          account={() => navigation.navigate('Account')}
        />
      </View>
      {boards.length > 1 ? (
        <ScrollView
          horizontal
          showsHorizontalScrollIndicator={false}
          contentContainerStyle={styles.squares}
        >
          {boards.map((one) => (
            <Square
              key={one.space}
              space={spaceOf(one.space)}
              computer={names.get(computerOf(one.space))}
              count={needs(one, seen).length}
              chosen={one === board}
              choose={() => navigation.setParams({ space: one.space })}
            />
          ))}
        </ScrollView>
      ) : null}
      {board ? (
        <BoardView
          key={board.space}
          board={board}
          title={[visible(spaceOf(board.space)?.name ?? ''), names.get(computerOf(board.space))]
            .filter(Boolean)
            .join(' · ')}
          now={now}
          open={(place) => navigation.navigate('Channel', { space: board.space, ...place })}
          openThread={(id) => navigation.navigate('Thread', { id })}
        />
      ) : (
        <NoBoard />
      )}
    </ScrollView>
  );
}

function NoBoard() {
  const { computers } = useClient();
  const connected = computers.filter(isConnected);
  if (connected.length === 0 || connected.some((one) => offers(one, 'board') && !one.live)) {
    return computers.some((one) => one.connection.phase === 'connecting') || connected.length ? (
      <ActivityIndicator color={colors.muted} style={styles.empty} />
    ) : (
      <Text style={[type.body, styles.empty, styles.center]}>
        Nothing is saved on this phone yet.
      </Text>
    );
  }
  const old = !connected.some((one) => offers(one, 'board'));
  return (
    <View style={styles.empty}>
      <Text accessibilityRole="header" style={[type.title, styles.center]}>
        {old ? 'Update Globe on your computer' : 'No team yet'}
      </Text>
      <Text style={[type.small, styles.center]}>
        {old
          ? 'Its version has no Main Chat for a phone.'
          : 'Open Main Chat in a space on your computer and set up its agents. The space then shows up here.'}
      </Text>
    </View>
  );
}

function Square({
  space,
  computer,
  count,
  chosen,
  choose,
}: {
  space: Space | undefined;
  computer: string | undefined;
  count: number;
  chosen: boolean;
  choose: () => void;
}) {
  const name = visible(space?.name ?? '');
  const waits = count > 0 && `${count} ${count === 1 ? 'needs' : 'need'} you`;
  return (
    <Pressable
      accessibilityRole="tab"
      accessibilityLabel={[name, computer && `on ${computer}`, waits].filter(Boolean).join(', ')}
      accessibilityState={{ selected: chosen }}
      onPress={choose}
      style={({ pressed }) => [styles.square, pressed && { opacity: 0.6 }]}
    >
      <View style={[styles.ring, chosen && { borderColor: colors.text }]}>
        <SpaceBadge space={space} size={48} />
        {count > 0 ? <Count count={count} style={styles.onSquare} /> : null}
      </View>
      <Text
        maxFontSizeMultiplier={CHROME_SCALE}
        numberOfLines={1}
        style={[styles.squareName, chosen && { color: colors.text }]}
      >
        {name}
      </Text>
    </Pressable>
  );
}

function Count({ count, style }: { count: number; style?: object }) {
  return (
    <View style={[styles.count, style]}>
      <Text maxFontSizeMultiplier={1.2} style={styles.countText}>
        {badge(count)}
      </Text>
    </View>
  );
}

function BoardView({
  board,
  title,
  now,
  open,
  openThread,
}: {
  board: Board;
  title: string;
  now: number;
  open: (place: Open) => void;
  openThread: (id: string) => void;
}) {
  const state = useClient();
  const [showClosed, setShowClosed] = useState(false);
  const waiting = needs(board, state.seen);
  const connected = computerFor(state, board.space)?.boardsLive ?? false;
  const tasks = [...board.tasks].sort((a, b) => b.id - a.id);
  const current = tasks.filter(isOpen);
  const closed = tasks.filter((task) => !isOpen(task));
  const { main } = board;
  const busy = mainState(board);
  return (
    <>
      <Text accessibilityRole="header" numberOfLines={2} style={styles.space}>
        {title}
      </Text>
      <Heading title="Needs you" count={waiting.length} />
      {waiting.length === 0 ? (
        <Text style={[type.small, styles.nothing]}>
          Nothing now. Questions, mentions and chats that wait for you show up here.
        </Text>
      ) : (
        <View style={styles.cards}>
          {waiting.map((need) => (
            <NeedCard
              key={need.type === 'chat' ? need.thread : `${need.type}-${need.at}`}
              need={need}
              now={now}
              open={open}
              openThread={openThread}
            >
              {need.type === 'question' ? (
                <Choices
                  space={board.space}
                  question={need.at}
                  options={need.question.options}
                  standing={answering(need.at, undefined, board, state.acts)}
                  connected={connected}
                />
              ) : null}
            </NeedCard>
          ))}
        </View>
      )}

      <Pressable
        accessibilityRole="button"
        accessibilityLabel={`main-chat, ${nameOf(main.by)}, ${busy}`}
        onPress={() => open({})}
        style={({ pressed }) => [styles.main, pressed && { backgroundColor: colors.chosen }]}
      >
        <Avatar by={main.by} />
        <View style={styles.grow}>
          <Text style={[type.label, styles.bold]}># main-chat</Text>
          <Text numberOfLines={1} style={type.small}>
            {[nameOf(main.by), busy].filter(Boolean).join(' · ')}
          </Text>
        </View>
        <Icon name="chevron-forward" size={16} />
      </Pressable>

      <Heading title="Tasks" count={current.length} />
      {current.length === 0 ? (
        <Text style={[type.small, styles.nothing]}>
          No open task. Write in # main-chat what you want done.
        </Text>
      ) : null}
      {current.map((task) => (
        <TaskRow key={task.id} task={task} open={() => open({ task: task.id })} />
      ))}
      {closed.length > 0 ? (
        <>
          <Pressable
            accessibilityRole="button"
            accessibilityState={{ expanded: showClosed }}
            onPress={() => setShowClosed(!showClosed)}
            style={({ pressed }) => [styles.fold, pressed && { opacity: 0.6 }]}
          >
            <Text style={[styles.heading, styles.grow]}>{`Closed (${closed.length})`}</Text>
            <Icon name={showClosed ? 'chevron-down' : 'chevron-forward'} size={15} />
          </Pressable>
          {showClosed
            ? closed.map((task) => (
                <TaskRow key={task.id} task={task} open={() => open({ task: task.id })} />
              ))
            : null}
        </>
      ) : null}
    </>
  );
}

function Heading({ title, count }: { title: string; count: number }) {
  return (
    <View accessible accessibilityRole="header" style={styles.fold}>
      <Text style={styles.heading}>{title}</Text>
      {count > 0 && title === 'Needs you' ? <Count count={count} /> : null}
    </View>
  );
}

const WHY = { question: 'asks', mention: 'mentions you', chat: 'waits for you' } as const;

function NeedCard({
  need,
  now,
  open,
  openThread,
  children,
}: {
  need: Need;
  now: number;
  open: (place: Open) => void;
  openThread: (id: string) => void;
  children: ReactNode;
}) {
  const post = need.type === 'question' ? need.question : need.type === 'mention' ? need.mention : null;
  const by: Author = need.type === 'chat' ? need.by : post!.by;
  const task = need.type === 'mention' ? need.mention.task : undefined;
  const text = post
    ? plain(post.text)
    : need.type === 'chat' && need.title
      ? `Its chat about “${need.title}” needs a permission or an answer.`
      : 'Its chat needs a permission or an answer.';
  return (
    <View style={styles.card}>
      <View accessible style={styles.who}>
        <Avatar by={by} size={32} />
        <View style={styles.grow}>
          <Text style={[type.label, styles.bold]}>
            {nameOf(by)}
          </Text>
          <Text style={type.small}>
            {WHY[need.type]}
            {post ? ` · ${whenLabel(post.at_ms, now)}` : ''}
          </Text>
        </View>
      </View>
      <Text numberOfLines={need.type === 'mention' ? 6 : undefined} style={type.body}>
        {text}
      </Text>
      {children}
      {need.type === 'chat' ? (
        <Button label="Open chat" tone="primary" onPress={() => openThread(need.thread)} />
      ) : (
        <Button
          label={isLong(text) ? 'Read the rest' : task ? 'Open its task' : 'Open in # main-chat'}
          tone={need.type === 'mention' ? 'plain' : 'quiet'}
          onPress={() => open({ task, post: need.at })}
        />
      )}
    </View>
  );
}

function TaskRow({ task, open }: { task: BoardTask; open: () => void }) {
  const word = doing(task);
  const branch = visible(task.branch ?? '');
  const title = visible(task.title);
  const name = nameOf(task.by);
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={[title, name, word, branch && `branch ${branch}`, replies(task.replies)]
        .filter(Boolean)
        .join(', ')}
      onPress={open}
      style={({ pressed }) => [styles.task, pressed && { backgroundColor: colors.raised }]}
    >
      <Avatar by={task.by} />
      <View style={styles.grow}>
        <Text numberOfLines={2} style={type.label}>
          {title}
        </Text>
        <View style={styles.line}>
          <Text numberOfLines={1} style={[type.small, styles.agent]}>
            {name}
          </Text>
          <Dot task={task} />
          <Text
            numberOfLines={1}
            style={[type.small, { color: TASK_STATES[task.state].color, fontWeight: '600' }]}
          >
            {word}
          </Text>
        </View>
        {branch ? (
          <View style={styles.line}>
            <Icon name="git-branch-outline" size={13} />
            <Text numberOfLines={1} ellipsizeMode="middle" style={[type.small, styles.grow]}>
              {branch}
            </Text>
          </View>
        ) : null}
      </View>
      <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>
        {task.replies > 0 ? replies(task.replies) : ''}
      </Text>
    </Pressable>
  );
}

/** The state as a color. Hollow while nobody works on the task. */
export function Dot({ task }: { task: BoardTask }) {
  const { color } = TASK_STATES[task.state];
  const hollow = !task.running && (task.state === 'assigned' || task.state === 'dropped');
  return (
    <View
      style={[styles.dot, { borderColor: color, backgroundColor: hollow ? 'transparent' : color }]}
    />
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  content: { paddingBottom: 24 },
  strip: { paddingHorizontal: 16 },
  grow: { flex: 1 },
  bold: { fontWeight: '700' },
  center: { textAlign: 'center' },
  empty: { padding: 32, gap: 10 },
  squares: { paddingHorizontal: 10, paddingTop: 8, gap: 2 },
  square: { width: 76, alignItems: 'center', gap: 4 },
  ring: { padding: 3, borderRadius: 18, borderWidth: 2, borderColor: 'transparent' },
  squareName: { fontSize: 12, lineHeight: 16, fontWeight: '500', color: colors.muted },
  count: {
    minWidth: 20,
    height: 20,
    paddingHorizontal: 6,
    borderRadius: 10,
    alignItems: 'center',
    justifyContent: 'center',
    backgroundColor: '#ffcc81',
  },
  countText: { fontSize: 12, fontWeight: '700', color: colors.onBadge },
  onSquare: {
    position: 'absolute',
    top: -4,
    right: -6,
    borderWidth: 2,
    height: 24,
    minWidth: 24,
    borderRadius: 12,
    borderColor: colors.background,
  },
  space: { ...type.title, fontSize: 20, lineHeight: 26, paddingHorizontal: 16, paddingTop: 14 },
  heading: { ...type.small, fontWeight: '600' },
  fold: {
    minHeight: 44,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 16,
    paddingTop: 8,
  },
  nothing: { paddingHorizontal: 16, paddingBottom: 8 },
  cards: { gap: 10, paddingHorizontal: 12, paddingBottom: 6 },
  card: { gap: 8, padding: 14, borderRadius: 20, backgroundColor: colors.raised },
  who: { flexDirection: 'row', alignItems: 'center', gap: 10 },
  main: {
    minHeight: 60,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 12,
    marginHorizontal: 12,
    marginTop: 12,
    paddingHorizontal: 14,
    paddingVertical: 12,
    borderRadius: 20,
    backgroundColor: colors.raised,
  },
  task: {
    minHeight: 60,
    flexDirection: 'row',
    gap: 12,
    paddingHorizontal: 16,
    paddingVertical: 10,
  },
  agent: { flexShrink: 1, fontWeight: '600', color: colors.text },
  line: { flexDirection: 'row', alignItems: 'center', gap: 6 },
  dot: { width: 8, height: 8, borderRadius: 4, borderWidth: 1.5 },
});
