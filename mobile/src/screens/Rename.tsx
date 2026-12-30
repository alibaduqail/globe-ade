// A new title for a thread, in a sheet over it.

import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useState } from 'react';
import { StyleSheet, TextInput } from 'react-native';
import { cleanTitle, organizeNotice } from '../present-organize.ts';
import { computerFor, isConnected } from '../present-connect.ts';
import { LIMITS } from '../protocol.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Page } from '../ui/Page.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors } from '../ui/theme.ts';
import type { Routes } from './routes.ts';

export function RenameScreen({ navigation, route }: NativeStackScreenProps<Routes, 'Rename'>) {
  const { id } = route.params;
  const state = useClient();
  const connected = isConnected(computerFor(state, id));
  const old = state.threads.find((thread) => thread.id === id)?.title ?? '';
  const [text, write] = useState(old);
  const [notice, setNotice] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const title = cleanTitle(text);

  async function save() {
    if (!title || saving) return;
    if (title === old) return navigation.goBack();
    setNotice(null);
    setSaving(true);
    const reply = await client.organize(id, { op: 'rename', title });
    setSaving(false);
    const why = organizeNotice(reply, 'rename');
    if (why) setNotice(why);
    else navigation.goBack();
  }

  return (
    <Page title="Rename">
      <TextInput
        accessibilityLabel="The title of this thread"
        value={text}
        onChangeText={write}
        onSubmitEditing={() => void save()}
        autoFocus
        selectTextOnFocus
        maxLength={LIMITS.titleChars}
        keyboardAppearance="dark"
        returnKeyType="done"
        selectionColor={colors.link}
        style={styles.input}
      />
      {notice ? <Notice text={notice} tone="warning" /> : null}
      <Button
        label={saving ? 'Saving…' : 'Save'}
        tone="primary"
        disabled={!connected || !title || saving}
        onPress={() => void save()}
      />
      <Button label="Cancel" tone="quiet" onPress={() => navigation.goBack()} />
    </Page>
  );
}

const styles = StyleSheet.create({
  input: {
    minHeight: 50,
    borderRadius: 25,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff26',
    paddingHorizontal: 18,
    paddingVertical: 10,
    fontSize: 16,
    color: colors.text,
    backgroundColor: colors.raised,
  },
});
