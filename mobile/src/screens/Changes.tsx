// What the agent of a thread changed: the files, and the diff of one of them.
// Only to read. Staging and discarding stay on the computer.

import { useIsFocused } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { FlashList } from '@shopify/flash-list';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ActivityIndicator, Pressable, RefreshControl, StyleSheet, Text, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import type { Reply } from '../connection.ts';
import { visible } from '../present.ts';
import {
  changesNotice,
  describe,
  diffRows,
  fileRows,
  nothingToShow,
  spokenRow,
  type DiffRow,
} from '../present-changes.ts';
import { computerFor, isConnected } from '../present-connect.ts';
import type { ChangedFile, Result } from '../protocol.ts';
import { Button, Notice } from '../ui/common.tsx';
import { headerActions } from '../ui/header.tsx';
import { Icon } from '../ui/Icon.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, mono, type } from '../ui/theme.ts';
import type { Routes } from './routes.ts';

/** Asks when the screen comes up, when the computer is back, and on `load`. */
function useAsked<K extends Result['kind']>(
  thread: string,
  kind: K,
  what: 'list' | 'file',
  ask: () => Promise<Reply>,
  wanted: boolean,
) {
  const connected = isConnected(computerFor(useClient(), thread));
  const [found, setFound] = useState<Extract<Result, { kind: K }> | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  /** Only the last question counts. */
  const number = useRef(0);
  const load = useCallback(async () => {
    const mine = ++number.current;
    setLoading(true);
    const reply = await ask();
    if (mine !== number.current) return;
    setLoading(false);
    setProblem(changesNotice(reply, what));
    if (reply.kind === 'result' && reply.result.kind === kind) {
      setFound(reply.result as Extract<Result, { kind: K }>);
    }
  }, [ask, kind, what]);
  useEffect(() => {
    if (wanted) void load();
  }, [load, wanted, connected]);
  // A screen that is gone hears nothing any more.
  useEffect(() => () => void number.current++, []);
  return { found, problem, loading, load };
}

export function ChangesScreen({ navigation, route }: NativeStackScreenProps<Routes, 'Changes'>) {
  const { id } = route.params;
  const insets = useSafeAreaInsets();
  const ask = useCallback(() => client.listChanges(id), [id]);
  // Back from a file, the agent may have gone on.
  const focused = useIsFocused();
  const { found, problem, loading, load } = useAsked(id, 'change_list', 'list', ask, focused);
  /** Pulled down by the user, which has a sign of its own. */
  const [pulled, setPulled] = useState(false);
  const rows = useMemo(() => fileRows(found?.files ?? []), [found]);
  const missing = found ? found.total - found.files.length : 0;

  useLayoutEffect(() => {
    navigation.setOptions(
      headerActions([
        { label: 'Refresh', icon: ['arrow.clockwise', 'refresh'], onPress: () => void load() },
      ]),
    );
  }, [navigation, load]);

  return (
    <FlashList
      style={styles.screen}
      contentInsetAdjustmentBehavior="automatic"
      contentContainerStyle={{ paddingBottom: insets.bottom + 24 }}
      data={rows}
      keyExtractor={(row) => row.key}
      getItemType={(row) => row.type}
      refreshControl={
        <RefreshControl
          refreshing={pulled}
          tintColor={colors.muted}
          onRefresh={() => {
            setPulled(true);
            void load().finally(() => setPulled(false));
          }}
        />
      }
      renderItem={({ item }) =>
        item.type === 'heading' ? (
          <Text
            accessibilityRole="header"
            accessibilityLabel={`${item.title}, ${item.count}`}
            style={styles.heading}
          >
            {item.title} · {item.count}
          </Text>
        ) : (
          <File
            file={item.file}
            open={() => navigation.navigate('Change', { id, file: item.file })}
          />
        )
      }
      ListHeaderComponent={
        problem ? (
          <View style={styles.notice}>
            <Notice text={problem} tone="warning" />
            <Button label="Try again" disabled={loading} onPress={() => void load()} />
          </View>
        ) : null
      }
      ListEmptyComponent={
        loading ? (
          <Loading />
        ) : found && !problem ? (
          <Text style={[type.body, styles.empty]}>
            Nothing has changed in this thread’s worktree.
          </Text>
        ) : null
      }
      ListFooterComponent={
        missing > 0 ? (
          <Text style={[type.small, styles.empty]}>
            {missing === 1 ? 'One more file' : `${missing} more files`} changed. See all of them on
            your computer.
          </Text>
        ) : null
      }
    />
  );
}

const Loading = () => (
  <ActivityIndicator accessibilityLabel="Loading" color={colors.muted} style={styles.empty} />
);

const File = memo(function File({ file, open }: { file: ChangedFile; open: () => void }) {
  const { name, folder, kind, added, removed, binary, spoken } = describe(file);
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={spoken}
      accessibilityHint="Shows what changed in it"
      onPress={open}
      style={({ pressed }) => [styles.file, pressed && { backgroundColor: colors.raised }]}
    >
      <View style={styles.grow}>
        <Text numberOfLines={3} style={type.label}>
          {name}
        </Text>
        {folder ? (
          <Text numberOfLines={3} style={type.small}>
            {folder}
          </Text>
        ) : null}
        <Text style={type.small}>
          {kind}
          {binary ? ' · Binary' : null}
          {added ? (
            <>
              {' · '}
              <Text style={styles.plus}>{added}</Text> <Text style={styles.minus}>{removed}</Text>
            </>
          ) : null}
        </Text>
      </View>
      <Icon name="chevron-forward" size={16} />
    </Pressable>
  );
});

export function ChangeScreen({ navigation, route }: NativeStackScreenProps<Routes, 'Change'>) {
  const { id, file } = route.params;
  const insets = useSafeAreaInsets();
  const ask = useCallback(() => client.readChange(id, file.id), [id, file.id]);
  const { found, problem, loading, load } = useAsked(id, 'change_diff', 'file', ask, true);
  const rows = useMemo(() => diffRows(found?.diff ?? ''), [found]);
  const { name, folder, kind, spoken } = describe(file);

  useLayoutEffect(() => {
    navigation.setOptions({ title: name });
  }, [navigation, name]);

  return (
    <FlashList
      style={styles.screen}
      contentInsetAdjustmentBehavior="automatic"
      contentContainerStyle={{ paddingBottom: insets.bottom + 24 }}
      data={rows}
      keyExtractor={(row) => String(row.key)}
      getItemType={(row) => row.kind}
      renderItem={({ item }) => <Line row={item} />}
      ListHeaderComponent={
        <View style={styles.notice}>
          <Text accessibilityLabel={spoken} style={type.small}>
            {[folder + name, kind].join(' · ')}
          </Text>
          {problem ? (
            <>
              <Notice text={problem} tone="warning" />
              <Button label="Try again" disabled={loading} onPress={() => void load()} />
            </>
          ) : found?.cut ? (
            <Notice text="This is only the first part. See the rest on your computer." />
          ) : null}
        </View>
      }
      ListEmptyComponent={
        found ? (
          <Text style={[type.body, styles.empty]}>{nothingToShow(found, file)}</Text>
        ) : loading ? (
          <Loading />
        ) : null
      }
    />
  );
}

const SIGNS = { same: ' ', added: '+', removed: '−', place: '', note: '' };

/** One line of the diff. The sign tells an added one from a removed one, too. */
const Line = memo(function Line({ row }: { row: DiffRow }) {
  const { kind, text, more } = row;
  if (kind === 'place' || kind === 'note') {
    return (
      <Text accessibilityLabel={spokenRow(row)} style={[type.small, styles.place]}>
        {visible(text)}
      </Text>
    );
  }
  return (
    <View
      accessible
      accessibilityLabel={spokenRow(row)}
      style={[styles.line, kind === 'added' && styles.added, kind === 'removed' && styles.removed]}
    >
      <Text
        style={[
          styles.code,
          styles.sign,
          kind === 'added' && styles.plus,
          kind === 'removed' && styles.minus,
        ]}
      >
        {more ? ' ' : SIGNS[kind]}
      </Text>
      <Text style={[styles.code, styles.grow]}>{visible(text)}</Text>
    </View>
  );
});

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  grow: { flex: 1 },
  notice: { paddingHorizontal: 16, paddingVertical: 10, gap: 10 },
  empty: { padding: 32, textAlign: 'center' },
  heading: { ...type.small, fontWeight: '600', paddingHorizontal: 16, paddingTop: 18, paddingBottom: 4 },
  file: {
    minHeight: 60,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingHorizontal: 16,
    paddingVertical: 10,
  },
  plus: { color: colors.ok, fontWeight: '700' },
  minus: { color: colors.danger, fontWeight: '700' },
  place: { paddingHorizontal: 12, paddingVertical: 8, backgroundColor: colors.code },
  line: { flexDirection: 'row', gap: 8, paddingHorizontal: 12, paddingVertical: 1 },
  added: { backgroundColor: '#10291b' },
  removed: { backgroundColor: colors.dangerBack },
  code: { fontFamily: mono, fontSize: 13, lineHeight: 19, color: colors.text },
  sign: { textAlign: 'center' },
});
