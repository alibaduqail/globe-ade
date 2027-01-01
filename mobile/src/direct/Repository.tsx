// The files and Git changes of a thread's checkout, over a direct connection.
// Nothing changes on the computer before the person confirms it.

import { randomUUID } from 'expo-crypto';
import { useEffect, useReducer, useState } from 'react';
import { ActivityIndicator, Alert, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from 'react-native';
import { Button, FindField, Notice } from '../ui/common.tsx';
import { Icon } from '../ui/Icon.tsx';
import { colors, mono, type } from '../ui/theme.ts';
import type { DirectContext } from './context.ts';
import { RepositoryModel, shown, type Side } from './repository/model.ts';

const ROWS = 100;
const LINES = 200;

export default function Repository({ context }: { context: DirectContext }) {
  const [model, setModel] = useState<RepositoryModel | null>(null);
  const [, draw] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    const made = new RepositoryModel(context, randomUUID, draw);
    setModel(made);
    made.start();
    return () => made.close();
  }, [context]);

  const pending = model?.pending;
  useEffect(() => {
    if (!model || !pending) return;
    const cancel = () => model.cancel(pending);
    Alert.alert(
      pending.action,
      pending.question,
      [
        { text: 'Cancel', style: 'cancel', onPress: cancel },
        {
          text: pending.action,
          style: pending.discards ? 'destructive' : 'default',
          onPress: () => void model.confirm(pending),
        },
      ],
      { cancelable: true, onDismiss: cancel },
    );
  }, [model, pending]);

  if (!model) return null;
  return (
    <ScrollView
      automaticallyAdjustKeyboardInsets
      keyboardShouldPersistTaps="handled"
      style={styles.screen}
      contentContainerStyle={styles.body}
    >
      {model.canRead ? (
        <View accessibilityRole="tablist" style={styles.row}>
          {(['files', 'git'] as const).map((view) => (
            <Pressable
              key={view}
              accessibilityRole="tab"
              accessibilityState={{ selected: model.view === view }}
              onPress={() => void model.show(view)}
              style={[styles.tab, model.view === view && styles.chosen]}
            >
              <Text style={type.label}>{view === 'files' ? 'Files' : 'Git'}</Text>
            </Pressable>
          ))}
        </View>
      ) : null}
      {model.message ? <Notice text={model.message} /> : null}
      {model.busy || model.loading.size ? (
        <ActivityIndicator accessibilityLabel={model.busy ? 'Working' : 'Loading'} color={colors.muted} />
      ) : null}
      {model.view === 'files' ? <Files model={model} /> : <Git model={model} />}
    </ScrollView>
  );
}

function Files({ model }: { model: RepositoryModel }) {
  const [query, setQuery] = useState(model.query);
  const { file, list } = model;
  if (file) {
    return (
      <>
        <Button label="All files" tone="quiet" disabled={model.busy} onPress={() => model.closeFile()} />
        <Text accessibilityRole="header" style={type.title}>
          {shown(file.path)}
        </Text>
        <Text style={type.small}>
          {file.truncated
            ? 'Only the beginning is shown. This file is read-only.'
            : !file.form
              ? 'Read-only here.'
              : file.stale
                ? 'Reload before saving again.'
                : model.dirty
                  ? 'Unsaved changes.'
                  : ''}
          {file.form && shown(file.draft) !== file.draft ? ' Contains invisible characters.' : ''}
        </Text>
        {file.form ? (
          <TextInput
            accessibilityLabel={`Contents of ${shown(file.path)}`}
            autoCapitalize="none"
            autoComplete="off"
            autoCorrect={false}
            editable={!model.busy}
            keyboardAppearance="dark"
            multiline
            onChangeText={(text) => model.edit(text)}
            selectionColor={colors.link}
            spellCheck={false}
            style={[styles.input, styles.editor]}
            value={file.draft}
          />
        ) : (
          <Paged key={file.path} name={shown(file.path)} lines={file.contents.split('\n')} />
        )}
        {file.form ? (
          <Button
            label="Save"
            tone="primary"
            disabled={model.busy || !model.dirty || file.stale}
            onPress={() => model.save()}
          />
        ) : null}
        <Button label="Reload" disabled={model.busy} onPress={() => void model.reload()} />
      </>
    );
  }
  return (
    <>
      <FindField label="Search project files" text={query} write={setQuery} />
      <Button label="Search" onPress={() => void model.search(query)} />
      <Capped
        key={list?.paths.join('\n')}
        items={list?.paths ?? []}
        row={(path) => (
          <Pressable
            key={path}
            accessibilityRole="button"
            accessibilityLabel={`Open ${shown(path)}`}
            onPress={() => void model.open(path)}
            style={styles.item}
          >
            <Text style={styles.path}>{shown(path)}</Text>
          </Pressable>
        )}
      />
      {list?.truncated ? <Text style={type.small}>More files match. Narrow the search.</Text> : null}
      {list && !list.paths.length ? <Text style={type.small}>No tracked files match.</Text> : null}
    </>
  );
}

const SIDES: readonly { side: Side; title: string; verb: string }[] = [
  { side: 'unstaged', title: 'Not staged', verb: 'Stage selected' },
  { side: 'staged', title: 'Staged', verb: 'Unstage selected' },
];

function Git({ model }: { model: RepositoryModel }) {
  const { status, preview, writable, busy } = model;
  const summary = !status
    ? ''
    : !status.repo
      ? 'This folder is not a Git repository.'
      : [
          status.branch ? `Branch ${shown(status.branch)}.` : 'No named branch.',
          !status.paths.length && status.complete
            ? 'No changes.'
            : !status.complete
              ? 'Too many changes to show all of them. Use Git on the computer.'
              : writable
                ? ''
                : 'Read-only.',
        ].join(' ');
  return (
    <>
      {model.targets.length > 1 ? (
        <View accessibilityRole="radiogroup">
          {model.targets.map((target) => (
            <Check
              key={target.cwd}
              role="radio"
              label={shown(target.name)}
              checked={target.cwd === model.target.cwd}
              disabled={busy}
              press={() => void model.choose(target.cwd)}
            />
          ))}
        </View>
      ) : null}
      <Button label="Refresh" disabled={busy} onPress={() => void model.refresh()} />
      <Text style={type.small}>{summary}</Text>
      {status?.index ? (
        SIDES.map(({ side, title, verb }) =>
          status.index![side].length ? (
            <View key={side}>
              <Text accessibilityRole="header" style={type.title}>
                {title}
              </Text>
              <Capped
                key={status.index!.revision}
                items={status.index![side]}
                row={(path) => (
                  <Check
                    key={path}
                    role="checkbox"
                    label={shown(path)}
                    checked={model.chosen.has(`${side}\0${path}`)}
                    disabled={busy || !writable}
                    press={() => model.toggle(side, path)}
                  />
                )}
              />
              {writable ? (
                <Button label={verb} disabled={busy || !model.picked(side).length} onPress={() => model.move(side)} />
              ) : null}
            </View>
          ) : null,
        )
      ) : status ? (
        <Capped
          items={status.paths}
          row={(path) => (
            <Text key={path} style={styles.path}>
              {shown(path)}
            </Text>
          )}
        />
      ) : null}
      {writable && (status?.index?.staged.length || (model.canRead && status?.index?.unstaged.length)) ? (
        <Button
          label="Review changes"
          disabled={busy || model.loading.has('preview')}
          onPress={() => void model.review()}
        />
      ) : null}
      {preview?.working.length ? (
        <Paged key={status?.index?.revision} name="Unstaged diff · tracked files only" lines={preview.working} diff />
      ) : null}
      {preview?.patch ? (
        <>
          <Paged key={preview.patch} name="Staged diff" lines={preview.lines} diff />
          <TextInput
            accessibilityLabel="Commit message"
            editable={!busy}
            keyboardAppearance="dark"
            maxLength={10000}
            multiline
            onChangeText={(text) => model.write(text)}
            placeholder="Commit message"
            placeholderTextColor={colors.muted}
            selectionColor={colors.link}
            style={styles.input}
            value={model.commitMessage}
          />
          <Button label="Commit staged" tone="primary" disabled={!model.canCommit} onPress={() => model.commit()} />
        </>
      ) : null}
    </>
  );
}

function Check({
  role,
  label,
  checked,
  disabled,
  press,
}: {
  role: 'checkbox' | 'radio';
  label: string;
  checked: boolean;
  disabled: boolean;
  press: () => void;
}) {
  return (
    <Pressable
      accessibilityRole={role}
      accessibilityState={{ checked, disabled }}
      disabled={disabled}
      onPress={press}
      style={styles.item}
    >
      <Icon name={checked ? 'checkmark-circle' : 'ellipse-outline'} color={checked ? colors.link : colors.muted} />
      <Text style={styles.path}>{label}</Text>
    </Pressable>
  );
}

/** A long list, a screenful or more at a time. */
function Capped({ items, row }: { items: string[]; row: (item: string) => React.ReactNode }) {
  const [limit, setLimit] = useState(ROWS);
  return (
    <View>
      {items.slice(0, limit).map(row)}
      {items.length > limit ? (
        <Button label="Show more" tone="quiet" onPress={() => setLimit(limit + ROWS)} />
      ) : null}
    </View>
  );
}

/** Text or a diff, one page of lines at a time. */
function Paged({ name, lines, diff = false }: { name: string; lines: string[]; diff?: boolean }) {
  const [start, setStart] = useState(0);
  const end = Math.min(start + LINES, lines.length);
  return (
    <View>
      <ScrollView horizontal accessibilityLabel={name} style={styles.code}>
        <View>
          {lines.slice(start, end).map((line, at) => (
            <Text
              key={start + at}
              selectable
              style={[
                type.code,
                diff && line.startsWith('+') && styles.added,
                diff && line.startsWith('-') && styles.removed,
              ]}
            >
              {shown(line) || ' '}
            </Text>
          ))}
        </View>
      </ScrollView>
      {lines.length > LINES ? (
        <>
          <Text style={type.small}>
            Lines {start + 1} to {end} of {lines.length}
          </Text>
          <View style={styles.row}>
            <Button label="Previous lines" disabled={!start} onPress={() => setStart(start - LINES)} />
            <Button label="Next lines" disabled={end === lines.length} onPress={() => setStart(end)} />
          </View>
        </>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 16, gap: 12 },
  row: { flexDirection: 'row', flexWrap: 'wrap', gap: 8 },
  tab: { minHeight: 44, minWidth: 88, paddingHorizontal: 18, borderRadius: 22, alignItems: 'center', justifyContent: 'center' },
  chosen: { backgroundColor: colors.chosen },
  item: { minHeight: 44, flexDirection: 'row', alignItems: 'center', gap: 10, paddingVertical: 6 },
  path: { ...type.body, flex: 1, fontFamily: mono, fontSize: 14 },
  input: {
    minHeight: 88,
    borderRadius: 16,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    backgroundColor: colors.raised,
    color: colors.text,
    padding: 12,
    fontSize: 16,
    textAlignVertical: 'top',
  },
  editor: { ...type.code, minHeight: 240, maxHeight: 420 },
  code: { borderRadius: 16, backgroundColor: colors.code, padding: 12 },
  added: { color: colors.ok },
  removed: { color: colors.danger },
});
