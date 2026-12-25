// The choices that an agent offers with a question. One press answers it.

import * as Haptics from 'expo-haptics';
import { useRef, useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { visible } from '../present.ts';
import { chooseNotice, type Answering } from '../present-boards.ts';
import { Notice } from './common.tsx';
import { Icon } from './Icon.tsx';
import { client } from './phone.ts';
import { colors, type } from './theme.ts';

/** A tap that was meant for what stood here before must not answer this. */
const ARM_MS = 500;

/** The caller keys this by the question, so that a finger that is down answers no other one. */
export function Choices({
  space,
  question,
  options,
  standing,
  connected,
}: {
  space: string;
  question: number;
  options: string[];
  standing: Answering;
  connected: boolean;
}) {
  const shownAt = useRef(Date.now());
  const [notice, setNotice] = useState<string | null>(null);
  const picked = 'choice' in standing ? standing.choice : null;

  async function choose(choice: number) {
    if (Date.now() - shownAt.current < ARM_MS) return;
    const sent = client.choose(space, question, choice);
    // A second tap, from before the buttons could show the first.
    if (!sent) return;
    setNotice(null);
    void Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Medium);
    setNotice(chooseNotice(await sent));
  }

  return (
    <View style={styles.choices}>
      {options.map((option, at) => {
        const mine = picked === at;
        const open = standing.state === 'open' && connected;
        return (
          <Pressable
            key={at}
            accessibilityRole="button"
            accessibilityState={{ disabled: !open, selected: mine }}
            disabled={!open}
            onPress={() => void choose(at)}
            style={({ pressed }) => [
              styles.choice,
              mine && styles.mine,
              pressed && { opacity: 0.7 },
              !open && !mine && { opacity: 0.45 },
            ]}
          >
            <Text style={[type.label, styles.text]}>{visible(option)}</Text>
            {mine ? <Icon name="checkmark" size={18} color={colors.link} /> : null}
          </Pressable>
        );
      })}
      {standing.state === 'sending' ? <Text style={type.small}>Sending…</Text> : null}
      {standing.state === 'skipped' ? (
        <Text style={type.small}>The agent went on without an answer.</Text>
      ) : null}
      {notice ? <Notice text={notice} tone="warning" /> : null}
    </View>
  );
}

const styles = StyleSheet.create({
  choices: { gap: 8, marginTop: 6, marginBottom: 8 },
  choice: {
    minHeight: 46,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 16,
    paddingVertical: 10,
    borderRadius: 16,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff2e',
    backgroundColor: colors.chosen,
  },
  mine: { borderColor: colors.link, backgroundColor: '#1a2440' },
  text: { flex: 1 },
});
