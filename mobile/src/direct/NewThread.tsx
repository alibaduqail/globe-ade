// The page that starts a thread in a direct project: the first message, the
// model that runs it and the folder that it works in.

import { useIsFocused } from '@react-navigation/native';
import { useEffect, useState, useSyncExternalStore, type ReactNode } from 'react';
import { StyleSheet, Text, TextInput, View } from 'react-native';
import { visible } from '../present.ts';
import { Button, Notice, useSearchBack } from '../ui/common.tsx';
import { Page, Row, Section } from '../ui/Page.tsx';
import { colors, type } from '../ui/theme.ts';
import { promptProblem } from './client.ts';
import type { Launch, Workspace } from './launch.ts';
import { direct, useDirect } from './platform.ts';

const WORKSPACES: readonly { id: Workspace; label: string; detail: string }[] = [
  {
    id: 'worktree',
    label: 'Separate copy',
    detail: 'Made at the current Git commit. A folder without Git needs Project folder.',
  },
  {
    id: 'root',
    label: 'Project folder',
    detail: 'The agent works in the folder itself. Other threads can change the same files.',
  },
];

export function NewThread({ close, open, children }: {
  close: () => void;
  /** Shows the thread that just started. */
  open: (thread: string) => void;
  /** What stands between this phone and the computer. */
  children: ReactNode;
}) {
  const { launch, shell, phase } = useDirect();
  const focused = useIsFocused();
  useSearchBack(true, close);

  const wanted = phase === 'online' && launch.models === null && !launch.loading && !launch.modelsProblem;
  useEffect(() => {
    if (wanted) direct.launch.load();
  }, [wanted]);

  const ready = launch.started && shell?.threads.has(launch.started) ? launch.started : null;
  useEffect(() => {
    if (!ready || !focused) return;
    direct.launch.opened();
    open(ready);
  }, [ready, focused, open]);

  return (
    <Page title="New thread">
      {children}
      {launch.change ? <Sent change={launch.change} online={phase === 'online'} /> : null}
      {launch.started ? <Notice text="The thread started. Waiting for it to appear…" /> : null}
      <FirstMessage />
      <Section title="Model">
        {launch.models?.map(({ selection, label }, at) => (
          <Row
            key={JSON.stringify(selection)}
            first={at === 0}
            icon={same(selection, launch.model?.selection) ? 'radio-button-on' : 'radio-button-off'}
            chosen={same(selection, launch.model?.selection)}
            label={visible(label)}
            press={() => direct.launch.chooseModel(selection)}
          />
        ))}
        {launch.models?.length ? null : (
          <Text style={[type.small, styles.inside]}>
            {launch.models
              ? 'No model is available. Check the agents on the computer.'
              : launch.modelsProblem || 'Checking which models the computer has…'}
          </Text>
        )}
      </Section>
      {launch.models?.length && !launch.model ? (
        <Text style={type.small}>Choose a model. The project’s own isn’t available.</Text>
      ) : null}
      <Button label="Check models again" tone="quiet" disabled={launch.loading || phase !== 'online'} onPress={direct.launch.load} />
      <Section title="Where it works" foot="The agent asks before it acts.">
        {WORKSPACES.map(({ id, label, detail }, at) => (
          <Row
            key={id}
            first={at === 0}
            icon={launch.workspace === id ? 'radio-button-on' : 'radio-button-off'}
            chosen={launch.workspace === id}
            label={label}
            detail={detail}
            press={() => direct.launch.chooseWorkspace(id)}
          />
        ))}
      </Section>
      <Button label="Back to threads" onPress={close} />
    </Page>
  );
}

const same = (a: { instanceId: string; model: string }, b?: { instanceId: string; model: string }) =>
  a.instanceId === b?.instanceId && a.model === b.model;

/** Apart from the rest, so that a typed letter draws only the field. */
function FirstMessage() {
  // At once and not with the next frame, or the field would undo fast typing.
  const text = useSyncExternalStore(direct.subscribe, () => direct.getState().launch.draft);
  const [problem, setProblem] = useState('');
  const target = direct.launch.target();
  return (
    <>
      {problem ? <Notice text={problem} tone="warning" /> : null}
      <TextInput
        accessibilityLabel="First message"
        placeholder="What should the agent do?"
        placeholderTextColor={colors.muted}
        value={text}
        onChangeText={(next) => {
          setProblem('');
          direct.launch.write(next);
        }}
        multiline
        keyboardAppearance="dark"
        selectionColor={colors.link}
        style={styles.input}
      />
      <Button
        // A press that began on one choice must not start another.
        key={target}
        label="Start thread"
        tone="primary"
        disabled={!text.trim() || !direct.launch.canStart()}
        onPress={() => {
          const why = promptProblem(text);
          setProblem(why);
          if (!why) direct.launch.start(target);
        }}
      />
    </>
  );
}

/** The request that went out and isn't a thread yet. */
function Sent({ change, online }: { change: Launch; online: boolean }) {
  const where = WORKSPACES.find(({ id }) => id === change.workspace)!.label;
  return (
    <View style={styles.card}>
      <Text accessibilityLiveRegion="polite" style={type.label}>
        {change.state === 'pending' ? 'Starting…' : change.state === 'failed' ? 'Not started' : 'Not confirmed'}
      </Text>
      {change.problem ? <Text style={[type.small, { color: colors.warning }]}>{visible(change.problem)}</Text> : null}
      <Text style={type.small}>{visible(change.model)} · {where}</Text>
      <Text numberOfLines={6} style={type.body}>{visible(change.text)}</Text>
      {change.state === 'uncertain' ? (
        <>
          <Text style={type.small}>
            Sending the same request again can start it only once. If you put it away and start anew, you
            may get two threads.
          </Text>
          <Button
            key={`retry:${change.key}`}
            label="Send the same request again"
            disabled={!online}
            onPress={() => void direct.launch.retry(change.key)}
          />
        </>
      ) : null}
      {change.state === 'pending' ? null : (
        <Button
          key={`dismiss:${change.key}`}
          label={change.state === 'uncertain' ? 'I checked, put it away' : 'OK'}
          tone="quiet"
          onPress={() => direct.launch.dismiss(change.key)}
        />
      )}
    </View>
  );
}

const styles = StyleSheet.create({
  card: { gap: 8, padding: 16, borderRadius: 20, backgroundColor: colors.raised },
  inside: { padding: 16 },
  input: {
    minHeight: 96, maxHeight: 220, borderRadius: 20, borderWidth: StyleSheet.hairlineWidth, borderColor: '#ffffff26',
    paddingHorizontal: 18, paddingVertical: 14, fontSize: 16, color: colors.text, backgroundColor: colors.raised,
    textAlignVertical: 'top',
  },
});
