// A prompt or a post that is on its way: what became of it and what can be done.

import { Alert, StyleSheet, Text, View } from 'react-native';
import type { PromptAction, PromptRow } from '../present.ts';
import { Button } from '../ui/common.tsx';
import { colors, type } from '../ui/theme.ts';

const LABELS: Record<PromptAction, string> = {
  again: 'Send again',
  edit: 'Edit',
  discard: 'Discard',
};

export function PromptCard({
  row,
  what = 'prompt',
  act,
}: {
  row: PromptRow;
  what?: 'prompt' | 'post';
  act: (action: PromptAction, row: PromptRow) => void;
}) {
  function press(action: PromptAction) {
    if (action !== 'discard') return act(action, row);
    Alert.alert(`Discard this ${what}?`, row.text.slice(0, 200), [
      { text: 'Keep', style: 'cancel' },
      { text: 'Discard', style: 'destructive', onPress: () => act(action, row) },
    ]);
  }
  return (
    <View style={styles.card}>
      <Text
        accessibilityLiveRegion="polite"
        style={[type.small, styles.label, row.warn && { color: colors.warning }]}
      >
        {row.label}
      </Text>
      <Text numberOfLines={3} style={type.body}>
        {row.text}
      </Text>
      {row.detail ? <Text style={type.small}>{row.detail}</Text> : null}
      {row.actions.length ? (
        <View style={styles.actions}>
          {row.actions.map((action) => (
            <Button key={action} label={LABELS[action]} onPress={() => press(action)} />
          ))}
        </View>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create({
  card: { borderRadius: 18, padding: 14, gap: 4, backgroundColor: colors.raised },
  label: { fontWeight: '600' },
  actions: { flexDirection: 'row', flexWrap: 'wrap', gap: 8, marginTop: 4 },
});
