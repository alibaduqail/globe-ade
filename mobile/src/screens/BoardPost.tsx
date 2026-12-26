import { memo, useMemo, useState } from 'react';
import { Pressable, StyleSheet, Text, View, useWindowDimensions } from 'react-native';
import type { ClientState } from '../client.ts';
import { modelName, visible } from '../present.ts';
import { answering, doing, movedTo, nameOf, plain, postBlocks, replies, type PostLine } from '../present-boards.ts';
import type { BoardTask, Post, PostMark } from '../protocol.ts';
import { Avatar } from '../ui/Agent.tsx';
import { Choices } from '../ui/Choices.tsx';
import { Button } from '../ui/common.tsx';
import { MarkdownBlock } from '../ui/Markdown.tsx';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { Dot } from './MainChat.tsx';

export type Quote = NonNullable<NonNullable<Post['details']>['reply']>;

type Props = {
  line: PostLine;
  marked: boolean;
  board: ClientState['boards'][number] | undefined;
  acts: ClientState['acts'];
  connected: boolean;
  support: boolean;
  inThread: boolean;
  openTask: (id: number) => void;
  openQuote: (quote: Quote) => void;
  openActions: (post: Post) => void;
  mark: (mark: PostMark) => void;
};

export function BoardPost({
  line, marked, board, acts, connected, support, inThread, openTask, openQuote, openActions, mark,
}: Props) {
  const { width, fontScale } = useWindowDimensions();
  if (line.type === 'day') {
    return (
      <View accessible accessibilityRole="header" style={styles.day}>
        <View style={styles.rule} />
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.dayText}>{line.label}</Text>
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
  const standing = post.kind === 'question' ? answering(post.id, post.choice, board, acts) : null;
  const assigned = post.kind === 'task' ? post.task : undefined;
  const taskId = assigned ?? post.details?.task;
  const task = board?.tasks.find((one) => one.id === taskId);
  const taskStep = post.kind === 'state' ? movedTo(post.state) : assigned !== undefined ? 'Assigned' : '';
  const to = post.details?.to ?? (task && assigned !== undefined ? nameOf(task.by) : null);
  const lead = taskId !== undefined && !inThread;
  const agent = post.by.kind === 'main' || post.by.kind === 'task';
  const model = post.by.model && post.by.provider
    ? modelName([], { provider: post.by.provider, id: post.by.model }) : null;
  const quote = post.details?.reply;
  const seen = post.details?.seen ?? [];
  const reactions = post.details?.reactions ?? [];
  const pinned = post.details?.pinned ?? false;
  return (
    <Pressable
      accessible={false}
      accessibilityActions={!post.removed ? [{ name: 'menu', label: 'Post actions' }] : undefined}
      onAccessibilityAction={({ nativeEvent }) => { if (nativeEvent.actionName === 'menu') openActions(post); }}
      onLongPress={!post.removed ? () => openActions(post) : undefined}
      style={[styles.post, joined && styles.joined, forYou && styles.forYou, marked && styles.marked]}
    >
      {quote ? <QuoteLine quote={quote} open={() => openQuote(quote)} /> : null}
      <View style={styles.layout}>
        <View style={styles.side}>
          {joined ? null : <Avatar by={post.by} size={40} round badge />}
        </View>
        <View style={styles.grow}>
          {joined ? null : (
            <View accessible style={styles.head}>
              <Text style={styles.name}>{nameOf(post.by)}</Text>
              {agent ? <Text style={styles.agent}>AGENT</Text> : null}
              {model && width / fontScale > 435 ? <Text style={styles.time}>{model}</Text> : null}
              <Text style={styles.time}>{time}</Text>
            </View>
          )}
          {post.removed ? (
            <Text style={[type.small, styles.removed]}>You removed this post.</Text>
          ) : (
            <>
              {lead || taskStep ? (
                <Text style={styles.step}>
                  {to && lead ? <><Text style={styles.mention}>@{visible(to)}</Text>{' '}</> : null}
                  {lead ? (
                    <Text accessibilityRole="link" onPress={() => openTask(taskId)} style={styles.link}>
                      T{taskId}
                    </Text>
                  ) : null}
                  {taskStep ? <Text style={styles.bold}> {taskStep}</Text> : null}
                  {assigned !== undefined && post.kind === 'task' ? <>: {visible(post.title)}</> : null}
                </Text>
              ) : null}
              {assigned !== undefined ? (
                <TaskCard id={assigned} task={task} open={() => openTask(assigned)} />
              ) : <Body post={post} />}
            </>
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
          {!post.removed && (pinned || seen.length > 0 || reactions.length > 0) ? (
            <View style={styles.marks}>
              {pinned ? <Text accessibilityLabel="Pinned" style={styles.chip}>Pinned</Text> : null}
              {seen.length ? (
                <Text accessibilityLabel={`Seen by ${seen.map(visible).join(', ')}`} style={styles.chip}>
                  👀 {seen.length}
                </Text>
              ) : null}
              {reactions.map((emoji) => (
                <Text
                  key={emoji}
                  accessibilityRole={support ? 'button' : 'text'}
                  accessibilityLabel={`Remove reaction ${emoji}`}
                  onPress={support && connected ? () => mark({ op: 'react', post: post.id, emoji, on: false }) : undefined}
                  style={[styles.chip, styles.reacted]}
                >
                  {emoji} 1
                </Text>
              ))}
            </View>
          ) : null}
        </View>
      </View>
    </Pressable>
  );
}

export function QuoteLine({ quote, open, pin = false }: { quote: Quote; open: () => void; pin?: boolean }) {
  const label = quote.removed ? 'Post removed' : plain(quote.text).replace(/\s+/g, ' ');
  return (
    <Pressable
      style={styles.quote}
      accessibilityRole="button"
      accessibilityLabel={`Go to post by ${nameOf(quote.by)}. ${label}`}
      onPress={open}
    >
      {pin ? null : <View style={styles.elbow} />}
      <Avatar by={quote.by} size={16} round />
      <Text numberOfLines={1} style={[type.small, styles.grow]}>{nameOf(quote.by)}  {label}</Text>
    </Pressable>
  );
}

const Body = memo(function Body({ post, whole = false }: { post: Post; whole?: boolean }) {
  const [all, setAll] = useState(whole);
  const { raws, start } = useMemo(() => postBlocks(post.by, post.text), [post]);
  const names = useMemo(() => new Map(post.details?.names?.map(({ handle, name }) =>
    [handle.toLowerCase(), visible(name)])), [post.details?.names]);
  return (
    <>
      {(all ? raws : raws.slice(0, start)).map((raw, at) => <MarkdownBlock key={at} raw={raw} names={names} />)}
      {raws.length > start && !whole ? (
        <Button label={all ? 'Show less' : 'Show more'} tone="quiet" onPress={() => setAll(!all)} style={styles.more} />
      ) : null}
    </>
  );
});

function TaskCard({ id, task, open }: { id: number; task?: BoardTask; open: () => void }) {
  const status = task ? doing(task) : null;
  const count = task ? replies(task.replies) : null;
  return (
    <Pressable accessibilityRole="button" accessibilityLabel={[`Thread T${id}`, status, count].filter(Boolean).join(', ')}
      onPress={open} style={({ pressed }) => [styles.task, pressed && { backgroundColor: colors.chosen }]}>
      {task ? <Dot task={task} /> : null}
      <Text style={styles.taskText}>Thread T{id}</Text>
      {task ? <Text style={[type.small, styles.grow]}>{status} · {count}</Text> : null}
    </Pressable>
  );
}

const styles = StyleSheet.create({
  grow: { flex: 1, minWidth: 0 },
  bold: { fontWeight: '700' },
  day: { flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 16, paddingVertical: 12 },
  rule: { flex: 1, height: StyleSheet.hairlineWidth, backgroundColor: '#ffffff26' },
  dayText: { ...type.small, fontWeight: '600' },
  note: { ...type.small, paddingLeft: 64, paddingRight: 16, paddingVertical: 5 },
  prompt: { marginHorizontal: 16, marginVertical: 8, paddingLeft: 12, borderLeftWidth: 3, borderColor: colors.tint },
  post: { paddingHorizontal: 14, paddingTop: 12, paddingBottom: 4, borderLeftWidth: 2, borderColor: 'transparent' },
  joined: { paddingTop: 0 },
  forYou: { backgroundColor: '#f0b2321c', borderColor: '#e8b04a' },
  marked: { backgroundColor: '#3c4e78' },
  layout: { flexDirection: 'row', gap: 12 },
  side: { width: 40, paddingTop: 2 },
  head: { flexDirection: 'row', flexWrap: 'wrap', alignItems: 'baseline', columnGap: 7 },
  name: { flexShrink: 1, fontSize: 15, lineHeight: 20, fontWeight: '700', color: colors.text },
  time: { fontSize: 12, lineHeight: 18, color: '#b0adbd' },
  agent: { backgroundColor: '#325bc9', color: '#fff', overflow: 'hidden', borderRadius: 4, paddingHorizontal: 5, fontSize: 10, fontWeight: '700' },
  quote: { flexDirection: 'row', alignItems: 'center', gap: 6, minHeight: 28, paddingLeft: 16 },
  elbow: { borderColor: '#8f8b9d', borderTopWidth: 2, borderLeftWidth: 2, borderTopLeftRadius: 7, width: 26, height: 11 },
  mention: { color: '#bccdff', backgroundColor: '#30416a' },
  link: { color: colors.link },
  step: { ...type.body, paddingTop: 3 },
  removed: { fontStyle: 'italic', paddingVertical: 4 },
  more: { alignSelf: 'flex-start', paddingHorizontal: 0, minHeight: 36, paddingVertical: 4 },
  marks: { flexDirection: 'row', flexWrap: 'wrap', gap: 6, marginVertical: 2 },
  chip: { ...type.small, color: colors.text, backgroundColor: '#ffffff12', borderRadius: 8, paddingHorizontal: 8, paddingVertical: 3, overflow: 'hidden' },
  reacted: { backgroundColor: '#30416a' },
  task: {
    alignSelf: 'flex-start', flexDirection: 'row', alignItems: 'center', gap: 7,
    marginVertical: 5, paddingVertical: 5, paddingHorizontal: 9,
    borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.line,
    backgroundColor: '#ffffff0a',
  },
  taskText: { color: colors.text, fontSize: 13, fontWeight: '500' },
});
