// The list: what needs the user, what runs, the rest, and the settled and
// archived ones.

import type { CompositeScreenProps } from '@react-navigation/native';
import type { NativeBottomTabScreenProps } from '@react-navigation/bottom-tabs/unstable';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { memo, useEffect, useLayoutEffect, useState } from 'react';
import {
  ActivityIndicator,
  Pressable,
  SectionList,
  StyleSheet,
  Text,
  View,
  useWindowDimensions,
} from 'react-native';
import { computerOf } from '../client.ts';
import {
  STATE_COLORS,
  ago,
  nextStep,
  sections,
  visible,
  type PromptAction,
  type PromptRow,
  type Section,
} from '../present.ts';
import { computerFor, computerNames, listLine, startingRows } from '../present-connect.ts';
import { offers } from '../present-organize.ts';
import type { Space, Thread } from '../protocol.ts';
import { isRunning, stateLabel } from '../threads.ts';
import { Button, ChipFace, ConnectionStrip, FindField, SpaceBadge } from '../ui/common.tsx';
import { headerActions, pageTitle } from '../ui/header.tsx';
import { Icon } from '../ui/Icon.tsx';
import { Menu } from '../ui/Menu.tsx';
import { client, useClient, useMinute } from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { PromptCard } from './Prompts.tsx';
import type { HomeTabs, Routes } from './routes.ts';

type Props = CompositeScreenProps<
  NativeBottomTabScreenProps<HomeTabs, 'Threads'>,
  NativeStackScreenProps<Routes>
>;

const FOLDED: ReadonlySet<string> = new Set(['Settled', 'Archived']);

export function ThreadsScreen({ navigation, route }: Props) {
  const state = useClient();
  const { connection, computers, spaces, threads, listLive } = state;
  const names = computerNames(computers);
  const filter = route.params?.space;
  /** What to look for, or null while the field isn't there. */
  const [find, setFind] = useState<string | null>(null);
  const [folded, setFolded] = useState(FOLDED);
  const now = useMinute();
  useEffect(() => client.openList(), []);

  // Another computer may still have threads to show.
  const refused = computers.length < 2 && connection.phase === 'refused';
  useLayoutEffect(() => {
    navigation.setOptions({
      ...pageTitle('Globe'),
      ...headerActions(
        refused
          ? []
          : [
              {
                label: 'Find a thread',
                icon: ['magnifyingglass', 'search'],
                onPress: () => setFind((old) => old ?? ''),
              },
            ],
      ),
    });
  }, [navigation, refused]);

  if (refused && connection.phase === 'refused') {
    const { refusal } = connection;
    return (
      <View style={[styles.screen, styles.middle]}>
        <Icon name="warning-outline" size={34} color={colors.warning} />
        <Text accessibilityRole="header" style={[type.title, styles.center]}>
          {refusal.message}
        </Text>
        {nextStep(refusal) ? (
          <Text style={[type.body, styles.center]}>{nextStep(refusal)}</Text>
        ) : null}
        <Button label="Try again" tone="primary" onPress={client.retry} />
        <Button label="Settings" onPress={() => navigation.navigate('Settings')} />
      </View>
    );
  }

  const space = new Map(spaces.map((s) => [s.id, s]));
  // A space that was removed filters nothing.
  const chosen = filter && space.has(filter) ? filter : null;
  const groups = sections(threads, chosen, find ?? '', (thread) =>
    offers(computerFor(state, thread.id), 'organize'),
  );
  const starting = startingRows(state);
  const nothingYet = !listLive && spaces.length === 0;
  // A search shows what it found, also in a folded group.
  const isFolded = (section: { title: string }) => !find && folded.has(section.title);

  function fold(title: string) {
    setFolded((old) => {
      const next = new Set(old);
      if (!next.delete(title)) next.add(title);
      return next;
    });
  }

  function act(action: PromptAction, row: PromptRow) {
    if (action === 'discard') return client.discard(row.id);
    if (action === 'again') return void client.sendAgain(row.id);
    client.setDraft('new', [client.draft('new'), row.text].filter(Boolean).join('\n'));
    client.discard(row.id);
    navigation.navigate('NewThread');
  }

  return (
    <SectionList
      style={styles.screen}
      contentInsetAdjustmentBehavior="automatic"
      keyboardDismissMode="on-drag"
      keyboardShouldPersistTaps="handled"
      contentContainerStyle={styles.content}
      sections={groups.map((group) => ({
        title: group.title,
        count: group.data.length,
        data: isFolded(group) ? [] : group.data,
      }))}
      keyExtractor={(thread) => thread.id}
      stickySectionHeadersEnabled={false}
      ItemSeparatorComponent={Separator}
      ListHeaderComponent={
        <View style={styles.top}>
          <ConnectionStrip
            line={listLine(state, now)}
            retry={client.retry}
            account={() => navigation.navigate('Account')}
          />
          {find === null ? null : (
            <FindField
              label="Find a thread"
              text={find}
              write={setFind}
              close={() => setFind(null)}
            />
          )}
          {spaces.length > 1 ? (
            <Filter
              spaces={spaces}
              names={names}
              chosen={chosen}
              choose={(id) => navigation.setParams({ space: id })}
            />
          ) : null}
          {starting.length ? (
            <>
              <Text accessibilityRole="header" style={styles.heading}>
                Not started yet
              </Text>
              {starting.map((row) => (
                <PromptCard key={row.id} row={row} act={act} />
              ))}
            </>
          ) : null}
        </View>
      }
      renderSectionHeader={({ section }) => (
        <GroupHeading
          title={section.title}
          count={section.count}
          folded={isFolded(section)}
          toggle={() => fold(section.title)}
        />
      )}
      renderItem={({ item }) => (
        <Row
          thread={item}
          space={space.get(item.space)}
          computer={names.get(computerOf(item.id))}
          when={ago(item.active_ms, now)}
          open={() => navigation.navigate('Thread', { id: item.id })}
        />
      )}
      ListEmptyComponent={
        find ? (
          <Text style={[type.body, styles.center, styles.empty]}>
            No thread{chosen ? ` in ${visible(space.get(chosen)!.name)}` : ''} has “{find.trim()}” in its
            title or branch.
          </Text>
        ) : nothingYet ? (
          <View style={styles.empty}>
            {connection.phase === 'connecting' || connection.phase === 'connected' ? (
              <ActivityIndicator color={colors.muted} />
            ) : (
              <Text style={[type.body, styles.center]}>Nothing is saved on this phone yet.</Text>
            )}
          </View>
        ) : (
          <View style={styles.empty}>
            <Text style={[type.title, styles.center]}>No threads yet</Text>
            <Text style={[type.small, styles.center]}>
              Start one here, or on your computer. It shows up by itself.
            </Text>
            <Button
              label="New thread"
              onPress={() => navigation.navigate('NewThread', { space: chosen ?? undefined })}
            />
          </View>
        )
      }
    />
  );
}

const Separator = () => <View style={styles.separator} />;

function Filter({
  spaces,
  names,
  chosen,
  choose,
}: {
  spaces: Space[];
  /** Of the computers, if there are several. */
  names: Map<string, string>;
  chosen: string | null;
  choose: (space: string | undefined) => void;
}) {
  const space = spaces.find((s) => s.id === chosen);
  const name = space ? visible(space.name) : 'All spaces';
  return (
    <View style={styles.filter}>
      <Menu
        label={`Showing ${name}`}
        hint="Shows the threads of one space"
        items={[
          { label: 'All spaces', on: !space, onPress: () => choose(undefined) },
          ...spaces.map((s) => ({
            label: visible(s.name),
            detail: names.get(computerOf(s.id)),
            on: s.id === chosen,
            mark: <SpaceBadge space={s} />,
            onPress: () => choose(s.id),
          })),
        ]}
      >
        <ChipFace
          mark={space ? <SpaceBadge space={space} size={18} /> : null}
          label={name}
          color={space && colors.text}
        />
      </Menu>
    </View>
  );
}

function GroupHeading({
  title,
  count,
  folded,
  toggle,
}: {
  title: Section['title'];
  count: number;
  folded: boolean;
  toggle: () => void;
}) {
  return (
    <Pressable
      accessibilityRole="header"
      accessibilityLabel={`${title}, ${count}`}
      accessibilityHint={folded ? 'Shows these threads' : 'Hides these threads'}
      accessibilityState={{ expanded: !folded }}
      onPress={toggle}
      style={({ pressed }) => [styles.group, pressed && { opacity: 0.6 }]}
    >
      <Text maxFontSizeMultiplier={CHROME_SCALE} style={[styles.heading, styles.grow]}>
        {title}
      </Text>
      <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.heading}>
        {count}
      </Text>
      <Icon name={folded ? 'chevron-forward' : 'chevron-down'} size={15} />
    </Pressable>
  );
}

const Row = memo(function Row({
  thread,
  space,
  computer,
  when,
  open,
}: {
  thread: Thread;
  space: Space | undefined;
  /** Its name, if there are several. */
  computer: string | undefined;
  /** When something last happened in it. */
  when: string;
  open: () => void;
}) {
  const { fontScale } = useWindowDimensions();
  const title = visible(thread.title);
  const word = stateLabel(thread);
  const spaceName = visible(space?.name ?? '');
  const branch = visible(thread.branch ?? '');
  // An ended turn needs no word. The time says enough.
  const quiet = thread.state === 'done' || thread.state === 'new';
  const bright = thread.unread || thread.needs_attention;
  const spoken = [
    title,
    computer && `on ${computer}`,
    spaceName,
    word,
    thread.needs_attention && 'needs you',
    thread.unread && 'unread',
    thread.pinned && 'pinned',
    branch && `branch ${branch}`,
    when,
  ];
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={spoken.filter(Boolean).join(', ')}
      onPress={open}
      style={({ pressed }) => [styles.row, pressed && { backgroundColor: colors.raised }]}
    >
      <View style={styles.badge}>
        <SpaceBadge space={space} />
      </View>
      <View style={styles.grow}>
        <View style={styles.line}>
          <Text
            // Large text needs the lines to say anything.
            numberOfLines={fontScale > CHROME_SCALE ? undefined : 2}
            style={[type.label, styles.grow, { color: bright ? colors.text : colors.muted }]}
          >
            {title}
          </Text>
          {isRunning(thread.state) && !thread.needs_attention ? (
            <ActivityIndicator size="small" color={STATE_COLORS[thread.state]} style={styles.busy} />
          ) : null}
          {quiet ? null : (
            <Text
              maxFontSizeMultiplier={CHROME_SCALE}
              style={[styles.state, { color: STATE_COLORS[thread.state] }]}
            >
              {word}
            </Text>
          )}
          {quiet || !isRunning(thread.state) ? (
            <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.when}>
              {when}
            </Text>
          ) : null}
          {thread.unread ? <View style={styles.dot} /> : null}
        </View>
        <View style={styles.line}>
          <Text numberOfLines={1} ellipsizeMode="middle" style={[type.small, styles.grow]}>
            {[computer, spaceName, branch].filter(Boolean).join(' · ')}
          </Text>
          {thread.pinned ? <Icon name="pin" size={13} /> : null}
        </View>
      </View>
    </Pressable>
  );
});

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  content: { paddingBottom: 24 },
  middle: { alignItems: 'center', justifyContent: 'center', padding: 24, gap: 14 },
  center: { textAlign: 'center' },
  grow: { flex: 1 },
  top: { paddingHorizontal: 16, paddingTop: 4, gap: 10 },
  filter: { flexDirection: 'row' },
  heading: { ...type.small, fontWeight: '600' },
  group: {
    minHeight: 44,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 16,
    paddingTop: 10,
  },
  row: {
    minHeight: 60,
    flexDirection: 'row',
    gap: 10,
    paddingHorizontal: 16,
    paddingVertical: 11,
  },
  badge: { paddingTop: 1 },
  line: { flexDirection: 'row', alignItems: 'flex-start', gap: 7 },
  busy: { height: 22, transform: [{ scale: 0.7 }], marginRight: -5 },
  state: { fontSize: 13, lineHeight: 22, fontWeight: '700' },
  when: { ...type.small, lineHeight: 22 },
  dot: { width: 8, height: 8, marginTop: 7, borderRadius: 4, backgroundColor: colors.link },
  separator: {
    height: StyleSheet.hairlineWidth,
    marginLeft: 46,
    backgroundColor: colors.line,
  },
  empty: { alignItems: 'center', padding: 32, gap: 10 },
});
