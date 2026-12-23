// The list: what needs the user, what runs, then the rest.

import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { memo, useEffect, useLayoutEffect, useState } from 'react';
import {
  ActivityIndicator,
  Pressable,
  ScrollView,
  SectionList,
  StyleSheet,
  Text,
  View,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { STATE_COLORS, newThreadRows, nextStep, sections, visible } from '../present.ts';
import type { PromptAction, PromptRow } from '../present.ts';
import type { Space, Thread } from '../protocol.ts';
import { stateLabel } from '../threads.ts';
import { Button, ConnectionStrip, SpaceBadge } from '../ui/common.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';
import { PromptCard } from './Prompts.tsx';
import type { Routes } from './routes.ts';

export function ThreadsScreen({ navigation }: NativeStackScreenProps<Routes, 'Threads'>) {
  const state = useClient();
  const { connection, spaces, threads, listLive, outbox } = state;
  const [filter, setFilter] = useState<string | null>(null);
  const insets = useSafeAreaInsets();
  useEffect(() => client.openList(), []);

  useLayoutEffect(() => {
    navigation.setOptions({
      headerLeft: () => (
        <Button
          label="Settings"
          tone="quiet"
          maxScale={1.3}
          onPress={() => navigation.navigate('Settings')}
        />
      ),
      headerRight: () => (
        <Button
          label="New"
          tone="quiet"
          maxScale={1.3}
          hint="Starts a new thread"
          onPress={() => navigation.navigate('NewThread', { space: filter ?? undefined })}
        />
      ),
    });
  }, [navigation, filter]);

  if (connection.phase === 'refused') {
    const { refusal } = connection;
    return (
      <View style={[styles.screen, styles.middle]}>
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
  const groups = sections(threads, chosen);
  const starting = newThreadRows(outbox, connection.phase === 'connected');
  const nothingYet = !listLive && spaces.length === 0;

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
      contentContainerStyle={{ paddingBottom: insets.bottom + 16 }}
      sections={groups}
      keyExtractor={(thread) => thread.id}
      stickySectionHeadersEnabled={false}
      ListHeaderComponent={
        <>
          <ConnectionStrip state={state} live={listLive} retry={client.retry} />
          <Filter spaces={spaces} chosen={chosen} choose={setFilter} />
          {starting.length ? (
            <View style={styles.starting}>
              <Text accessibilityRole="header" style={styles.section}>
                Not started yet
              </Text>
              {starting.map((row) => (
                <PromptCard key={row.id} row={row} act={act} />
              ))}
            </View>
          ) : null}
        </>
      }
      renderSectionHeader={({ section }) => (
        <Text accessibilityRole="header" style={[styles.section, styles.pad]}>
          {section.title}
        </Text>
      )}
      renderItem={({ item }) => (
        <Row
          thread={item}
          space={space.get(item.space)}
          open={() => navigation.navigate('Thread', { id: item.id })}
        />
      )}
      ListEmptyComponent={
        nothingYet ? (
          <View style={styles.empty}>
            {connection.phase === 'connecting' || connection.phase === 'connected' ? (
              <ActivityIndicator color={colors.text} />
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
            <Button label="New thread" onPress={() => navigation.navigate('NewThread')} />
          </View>
        )
      }
    />
  );
}

function Filter({
  spaces,
  chosen,
  choose,
}: {
  spaces: Space[];
  chosen: string | null;
  choose: (space: string | null) => void;
}) {
  if (spaces.length < 2) return null;
  const chip = (id: string | null, label: string, space?: Space) => (
    <Pressable
      key={id ?? ''}
      accessibilityRole="button"
      accessibilityState={{ selected: chosen === id }}
      accessibilityLabel={id ? `Only ${label}` : 'All spaces'}
      onPress={() => choose(id)}
      style={[styles.chip, chosen === id && styles.chosen]}
    >
      {space ? <SpaceBadge space={space} size={22} /> : null}
      <Text style={type.body}>{label}</Text>
    </Pressable>
  );
  return (
    <ScrollView horizontal showsHorizontalScrollIndicator={false} contentContainerStyle={styles.filter}>
      {chip(null, 'All')}
      {spaces.map((space) => chip(space.id, visible(space.name), space))}
    </ScrollView>
  );
}

const Row = memo(function Row({
  thread,
  space,
  open,
}: {
  thread: Thread;
  space: Space | undefined;
  open: () => void;
}) {
  const title = visible(thread.title);
  const word = stateLabel(thread);
  const spaceName = visible(space?.name ?? '');
  const branch = visible(thread.branch ?? '');
  const spoken = [
    title,
    spaceName,
    word,
    thread.needs_attention && 'needs you',
    thread.unread && 'unread',
    thread.pinned && 'pinned',
    branch && `branch ${branch}`,
  ];
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={spoken.filter(Boolean).join(', ')}
      onPress={open}
      style={({ pressed }) => [styles.row, pressed && { backgroundColor: colors.raised }]}
    >
      <SpaceBadge space={space} />
      <View style={styles.rowBody}>
        <Text numberOfLines={2} style={[type.body, thread.unread && styles.bold]}>
          {title}
        </Text>
        <Text numberOfLines={2} style={type.small}>
          <Text style={{ color: STATE_COLORS[thread.state], fontWeight: '600' }}>{word}</Text>
          {` · ${spaceName}`}
          {thread.pinned ? ' · Pinned' : ''}
        </Text>
        {branch ? (
          <Text numberOfLines={1} ellipsizeMode="middle" style={type.small}>
            {branch}
          </Text>
        ) : null}
      </View>
      <View style={[styles.dot, thread.unread && { backgroundColor: colors.unread }]} />
    </Pressable>
  );
});

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  middle: { alignItems: 'center', justifyContent: 'center', padding: 24, gap: 14 },
  center: { textAlign: 'center' },
  pad: { paddingHorizontal: 16 },
  section: {
    ...type.small,
    fontWeight: '700',
    textTransform: 'uppercase',
    paddingTop: 16,
    paddingBottom: 6,
  },
  starting: { paddingHorizontal: 16, gap: 8 },
  filter: { paddingHorizontal: 12, paddingTop: 10, gap: 8 },
  chip: {
    minHeight: 44,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 14,
    borderRadius: 22,
    backgroundColor: colors.chip,
  },
  chosen: { backgroundColor: colors.primary },
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 12,
    minHeight: 64,
    paddingHorizontal: 16,
    paddingVertical: 10,
  },
  rowBody: { flex: 1, gap: 2 },
  bold: { fontWeight: '700' },
  dot: { width: 9, height: 9, borderRadius: 5 },
  empty: { alignItems: 'center', padding: 32, gap: 10 },
});
