// The workflow runs, drafts and scheduled tasks of a thread's project, over a
// direct connection. Nothing changes on the computer before the person confirms.

import { randomUUID } from 'expo-crypto';
import { useEffect, useReducer, useState } from 'react';
import { ActivityIndicator, Alert, ScrollView, StyleSheet, Text, TextInput, View, type TextInputProps } from 'react-native';
import { Button, Notice } from '../ui/common.tsx';
import { colors, mono, type } from '../ui/theme.ts';
import { Automation as Model, STATUSES, ended, openWait, shown, type Detail } from './automation/model.ts';
import type { DirectContext } from './context.ts';

export default function Automation({ context }: { context: DirectContext }) {
  const [model, setModel] = useState<Model | null>(null);
  const [, draw] = useReducer((count: number) => count + 1, 0);
  useEffect(() => {
    const made = new Model(context, randomUUID, draw);
    setModel(made);
    void made.start();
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
        { text: 'Keep as is', style: 'cancel', onPress: cancel },
        {
          text: pending.action,
          style: pending.destructive ? 'destructive' : 'default',
          onPress: () => void model.confirm(pending),
        },
      ],
      { cancelable: true, onDismiss: cancel },
    );
  }, [model, pending]);

  if (!model) return null;
  if (!model.allowed) return <Notice text="Automation isn’t available to this session." />;
  const { capabilities, busy, loading, detail } = model;
  return (
    <ScrollView
      automaticallyAdjustKeyboardInsets
      keyboardShouldPersistTaps="handled"
      style={styles.screen}
      contentContainerStyle={styles.body}
    >
      {model.message ? <Notice text={model.message} /> : null}
      {busy || loading.size ? (
        <ActivityIndicator accessibilityLabel={busy ? 'Working' : 'Loading'} color={colors.muted} />
      ) : null}
      {capabilities && !model.can('read') ? <Notice text="Workflows aren’t available to this session." /> : null}
      {detail ? <RunDetail key={detail.run.runId} model={model} detail={detail} /> : null}
      {!detail && model.can('read') ? <Runs model={model} /> : null}
      {model.can('start') ? <Start model={model} /> : null}
      {model.can('drafts') ? <Drafts model={model} /> : null}
      {model.operate ? <Tasks model={model} /> : null}
    </ScrollView>
  );
}

function Runs({ model }: { model: Model }) {
  return (
    <View style={styles.group}>
      <Heading text="Runs" />
      <ScrollView horizontal contentContainerStyle={styles.row}>
        {['', ...STATUSES].map((status) => (
          <Button
            key={status}
            label={status || 'all'}
            tone={model.status === status ? 'primary' : 'plain'}
            onPress={() => void model.filter(status)}
          />
        ))}
      </ScrollView>
      <Button label="Refresh" tone="quiet" onPress={() => void model.list()} />
      {model.runs.length ? null : <Text style={type.small}>No runs to show.</Text>}
      {model.runs.map((run) => (
        <View key={run.runId} style={styles.card}>
          <Text style={type.label}>{shown(run.title ?? run.workflow)}</Text>
          <Text style={type.small}>
            {[run.status, run.progress?.step?.name, run.startedAt].filter(Boolean).map(shown).join(' · ')}
          </Text>
          <Button label="Open" onPress={() => void model.open(run.runId)} />
        </View>
      ))}
      {model.more ? <Button label="Show older runs" onPress={() => void model.older()} /> : null}
    </View>
  );
}

function RunDetail({ model, detail }: { model: Model; detail: Detail }) {
  const [value, setValue] = useState('');
  const [reason, setReason] = useState('');
  const { run, steps } = detail;
  const wait = openWait(detail);
  return (
    <View style={styles.group}>
      <Button label="Back to runs" tone="quiet" onPress={() => model.back()} />
      <Heading text={shown(run.title ?? run.workflow)} />
      <Text style={type.small}>{`${shown(run.status)} · version ${run.version} · started ${shown(run.startedAt)}`}</Text>
      {steps.map((step, index) => (
        <Text key={index} style={type.body}>{`${shown(step.name)} · ${shown(step.kind)} · ${shown(step.status)}`}</Text>
      ))}
      {model.can('control') && wait ? (
        <>
          <Field model={model} label="Signal value (JSON)" value={value} write={setValue} multiline />
          <Button label="Send signal" disabled={model.busy} onPress={() => void model.askSignal(value)} />
        </>
      ) : null}
      {model.can('control') && !ended(run) ? (
        <>
          <Field model={model} label="Reason (optional)" value={reason} write={setReason} />
          <Button label="Cancel run" tone="danger" disabled={model.busy} onPress={() => void model.askCancel(reason)} />
        </>
      ) : null}
    </View>
  );
}

function Start({ model }: { model: Model }) {
  const [workflow, setWorkflow] = useState('');
  const [input, setInput] = useState('{}');
  return (
    <View style={styles.group}>
      <Heading text="Start a run" />
      <Field model={model} label="Workflow name" value={workflow} write={setWorkflow} />
      <Field model={model} label="Input (JSON)" value={input} write={setInput} multiline />
      <Button label="Start" disabled={model.busy} onPress={() => void model.askStart(workflow, input)} />
    </View>
  );
}

function Drafts({ model }: { model: Model }) {
  const [source, setSource] = useState('');
  const [name, setName] = useState('');
  const [version, setVersion] = useState('');
  return (
    <View style={styles.group}>
      <Heading text="Private drafts" />
      <Field model={model} label="Workflow source" value={source} write={setSource} multiline />
      <Button label="Save draft" disabled={model.busy} onPress={() => void model.askDefine(source)} />
      <Field model={model} label="Draft name" value={name} write={setName} />
      <Field model={model} label="Draft version" value={version} write={setVersion} keyboardType="number-pad" />
      <Button label="Find draft" onPress={() => void model.findDraft(name, version)} />
      {model.drafts.map((draft) => (
        <View key={JSON.stringify(draft)} style={styles.card}>
          <Text style={type.label}>{`${shown(draft.name)} · version ${draft.version}`}</Text>
          {model.can('start') ? (
            <Button label="Run draft" disabled={model.busy} onPress={() => void model.askRunDraft(draft)} />
          ) : null}
          <Button label="Delete draft" tone="danger" disabled={model.busy} onPress={() => void model.askDeleteDraft(draft)} />
        </View>
      ))}
    </View>
  );
}

function Tasks({ model }: { model: Model }) {
  return (
    <View style={styles.group}>
      <Heading text="Scheduled tasks" />
      {model.tasksProblem ? <Notice text={model.tasksProblem} tone="warning" /> : null}
      {model.tasks.length || model.tasksProblem ? null : (
        <Text style={type.small}>No widget offers a task to run.</Text>
      )}
      {model.tasks.map((task, index) => (
        <View key={`${task.id} ${index}`} style={styles.card}>
          <Text style={type.label}>{`${task.widget} · ${task.label}`}</Text>
          <Button label="Run now" disabled={model.busy} onPress={() => void model.askRunTask(task)} />
        </View>
      ))}
    </View>
  );
}

const Heading = ({ text }: { text: string }) => (
  <Text accessibilityRole="header" style={type.title}>
    {text}
  </Text>
);

function Field({
  model,
  label,
  value,
  write,
  ...rest
}: { model: Model; label: string; value: string; write: (text: string) => void } & TextInputProps) {
  return (
    <TextInput
      accessibilityLabel={label}
      placeholder={label}
      placeholderTextColor={colors.muted}
      value={value}
      onChangeText={(text) => {
        // A question shows what was typed when it was asked.
        model.cancel(model.pending);
        write(text);
      }}
      autoCapitalize="none"
      autoCorrect={false}
      keyboardAppearance="dark"
      selectionColor={colors.link}
      style={[styles.input, rest.multiline && styles.code]}
      {...rest}
    />
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 16, gap: 20 },
  group: { gap: 10 },
  row: { flexDirection: 'row', gap: 8 },
  card: { backgroundColor: colors.raised, borderRadius: 14, padding: 12, gap: 6 },
  input: {
    minHeight: 44,
    borderRadius: 14,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    paddingHorizontal: 14,
    paddingVertical: 10,
    fontSize: 16,
    color: colors.text,
    backgroundColor: colors.raised,
  },
  code: { minHeight: 96, fontFamily: mono, textAlignVertical: 'top' },
});
