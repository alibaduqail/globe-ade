// A permission request or a question of the open thread. The caller keys this
// by the whole request, so a finger already down on an older one does nothing.

import { useEffect, useRef, useState } from 'react';
import {
  AccessibilityInfo, Pressable, ScrollView, StyleSheet, Text, TextInput, View, useWindowDimensions,
} from 'react-native';
import { visible } from '../present.ts';
import { Button } from '../ui/common.tsx';
import { Icon } from '../ui/Icon.tsx';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { readAnswers, type Answers, type Request } from './projection.ts';

/** A second tap meant for what was here before must not press what replaced it. */
const ARM_MS = 500;

export function AskCard({
  request,
  sending,
  answer,
}: {
  request: Request;
  sending: boolean;
  answer: (given: 'accept' | 'decline' | Answers) => void;
}) {
  const shownAt = useRef(Date.now());
  const [given, setGiven] = useState<Answers>({});
  const { height } = useWindowDimensions();
  const title = request.kind === 'approval' ? 'The agent asks for permission' : 'The agent asks';
  useEffect(() => AccessibilityInfo.announceForAccessibility(title), [title]);
  const send = (value: 'accept' | 'decline' | Answers) => {
    if (Date.now() - shownAt.current >= ARM_MS) answer(value);
  };

  function choose(question: string, value: string, multiple: boolean) {
    setGiven((old) => {
      const held = old[question]?.selected ?? [];
      const selected = held.includes(value)
        ? held.filter((one) => one !== value)
        : multiple
          ? [...held, value]
          : [value];
      // A written answer and a selection replace one another.
      return { ...old, [question]: { selected } };
    });
  }

  return (
    <View style={[styles.card, { maxHeight: height * 0.55 }]}>
      <ScrollView
        style={styles.scroll}
        contentContainerStyle={styles.content}
        keyboardShouldPersistTaps="handled"
        persistentScrollbar
        indicatorStyle="white"
      >
        <Text accessibilityRole="header" maxFontSizeMultiplier={CHROME_SCALE} style={type.title}>
          {title}
        </Text>
        {request.kind === 'approval' ? (
          <>
            <Text selectable style={[type.code, styles.input]}>
              {visible(request.prompt)}
            </Text>
            {request.reason ? <Text style={type.small}>{visible(request.reason)}</Text> : null}
          </>
        ) : (
          request.questions.map((question) => {
            const held = given[question.id];
            return (
              <View key={question.id} style={styles.question}>
                {question.header ? <Text style={type.small}>{visible(question.header)}</Text> : null}
                <Text style={type.body}>{visible(question.text)}</Text>
                {question.options.map((option) => {
                  const on = held?.selected?.includes(option.value) ?? false;
                  const icon = question.multiple
                    ? on ? 'checkbox' : 'square-outline'
                    : on ? 'radio-button-on' : 'radio-button-off';
                  return (
                    <Pressable
                      key={option.value}
                      accessibilityRole={question.multiple ? 'checkbox' : 'radio'}
                      accessibilityState={{ checked: on, disabled: sending }}
                      accessibilityLabel={visible([option.label, option.detail].filter(Boolean).join(', '))}
                      disabled={sending}
                      onPress={() => choose(question.id, option.value, question.multiple)}
                      style={[styles.option, on && styles.on]}
                    >
                      <Icon name={icon} size={20} color={on ? colors.link : colors.muted} />
                      <View style={styles.grow}>
                        <Text style={type.body}>{visible(option.label)}</Text>
                        {option.detail ? <Text style={type.small}>{visible(option.detail)}</Text> : null}
                      </View>
                    </Pressable>
                  );
                })}
                {question.custom ? (
                  <TextInput
                    accessibilityLabel={`Your answer to: ${visible(question.text)}`}
                    placeholder="Your answer"
                    placeholderTextColor={colors.muted}
                    keyboardAppearance="dark"
                    selectionColor={colors.link}
                    editable={!sending}
                    value={held?.text ?? ''}
                    onChangeText={(text) => setGiven((old) => ({ ...old, [question.id]: { text } }))}
                    style={[type.body, styles.input]}
                  />
                ) : null}
              </View>
            );
          })
        )}
      </ScrollView>
      <View style={styles.buttons}>
        {request.kind === 'approval' ? (
          request.decisions.map((decision) => (
            <Button
              key={decision}
              label={sending ? 'Sending…' : decision === 'accept' ? 'Allow once' : 'Decline'}
              tone={decision === 'accept' ? 'primary' : 'danger'}
              disabled={sending}
              style={styles.grow}
              onPress={() => send(decision)}
            />
          ))
        ) : (
          <Button
            label={sending ? 'Sending…' : 'Answer'}
            tone="primary"
            disabled={sending || !readAnswers(request.questions, given)}
            style={styles.grow}
            onPress={() => send(given)}
          />
        )}
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  card: {
    flexShrink: 1, gap: 8, padding: 16, borderRadius: 26,
    borderWidth: StyleSheet.hairlineWidth, borderColor: '#ffffff26', backgroundColor: colors.raised,
  },
  scroll: { flexGrow: 0, flexShrink: 1 },
  content: { gap: 10 },
  input: { minHeight: 44, padding: 12, borderRadius: 14, backgroundColor: colors.background },
  question: { gap: 6 },
  option: {
    minHeight: 44, flexDirection: 'row', alignItems: 'center', gap: 10,
    paddingHorizontal: 12, paddingVertical: 8, borderRadius: 14, backgroundColor: colors.background,
  },
  on: { backgroundColor: colors.chosen },
  buttons: { flexDirection: 'row', gap: 8 },
  grow: { flex: 1 },
});
