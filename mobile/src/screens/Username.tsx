// What agents call the user: asked once while joining, and in the settings.

import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useState } from 'react';
import { StyleSheet, Text, TextInput, View } from 'react-native';
import { visible } from '../present.ts';
import { listed } from '../present-connect.ts';
import {
  cleanUsername,
  offeredUsername,
  usernameHint,
  usernameProblem,
} from '../present-boards.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Page } from '../ui/Page.tsx';
import { client, useClient } from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import type { Routes } from './routes.ts';

function Field({ text, write, done }: { text: string; write: (text: string) => void; done: () => void }) {
  const name = cleanUsername(text);
  const problem = name ? usernameProblem(name) : null;
  return (
    <>
      <View style={styles.field}>
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.at}>
          @
        </Text>
        <TextInput
          accessibilityLabel="Your name for agents"
          maxFontSizeMultiplier={CHROME_SCALE}
          value={text}
          onChangeText={write}
          onSubmitEditing={done}
          autoCapitalize="none"
          autoCorrect={false}
          maxLength={40}
          placeholder="your-name"
          placeholderTextColor={colors.muted}
          keyboardAppearance="dark"
          returnKeyType="done"
          selectionColor={colors.link}
          style={styles.input}
        />
      </View>
      <Text style={[type.small, !!problem && { color: colors.warning }]}>
        {problem ?? usernameHint(name)}
      </Text>
    </>
  );
}

/** While joining. `who` is the account, whose name may do. */
export function AskUsername({ who }: { who: string }) {
  const [text, write] = useState(() => offeredUsername(who));
  const [failed, setFailed] = useState(false);
  const name = cleanUsername(text);
  const ready = !!name && !usernameProblem(name);

  function save() {
    if (!ready) return;
    client.setUsername(name).catch(() => setFailed(true));
  }

  return (
    <Page title="What should agents call you?">
      <Field text={text} write={write} done={save} />
      {failed ? <Notice text="This phone couldn’t save the name." tone="warning" /> : null}
      <Button label="Continue" tone="primary" disabled={!ready} onPress={save} />
      <Button label="Skip" tone="quiet" onPress={client.skipUsername} />
    </Page>
  );
}

export function UsernameScreen({ navigation }: NativeStackScreenProps<Routes, 'Username'>) {
  const { username, computers } = useClient();
  const [text, write] = useState(
    () => computers.find((one) => one.username)?.username ?? username?.name ?? '',
  );
  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const name = cleanUsername(text);
  const ready = !saving && (!name || !usernameProblem(name));

  async function save() {
    if (!ready) return;
    setNotice(null);
    setSaving(true);
    try {
      const replies = await client.setUsername(name);
      const called = (key: string) => visible(computers.find((one) => one.key === key)?.name ?? '');
      const refused = [...replies].flatMap(([key, reply]) =>
        reply.kind === 'error' ? [`${called(key)}: ${visible(reply.error.message)}`] : [],
      );
      const missed = [...replies].flatMap(([key, reply]) =>
        reply.kind === 'not_sent' || reply.kind === 'lost' ? [called(key)] : [],
      );
      if (refused.length + missed.length === 0) return navigation.goBack();
      setNotice(
        [
          ...refused,
          missed.length > 0 && `${listed(missed)} didn’t get it. Save again once it is connected.`,
        ]
          .filter(Boolean)
          .join(' '),
      );
    } catch {
      setNotice('This phone couldn’t save the name.');
    } finally {
      setSaving(false);
    }
  }

  return (
    <Page title="Your name">
      <Text style={type.body}>What the agents of every space call you.</Text>
      <Field text={text} write={write} done={() => void save()} />
      {notice ? <Notice text={notice} tone="warning" /> : null}
      <Button
        label={saving ? 'Saving…' : 'Save'}
        tone="primary"
        disabled={!ready}
        onPress={() => void save()}
      />
    </Page>
  );
}

const styles = StyleSheet.create({
  field: {
    minHeight: 50,
    flexDirection: 'row',
    alignItems: 'center',
    borderRadius: 25,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff26',
    paddingLeft: 18,
    backgroundColor: colors.raised,
  },
  at: { fontSize: 17, fontWeight: '600', color: colors.muted },
  input: { flex: 1, minHeight: 48, paddingLeft: 3, paddingRight: 18, fontSize: 17, color: colors.text },
});
