// An agent's permission request or question. The caller keys this by the whole
// request, so a changed request is a new card: a finger already down on the old
// buttons does nothing.

import { useEffect, useRef, useState } from 'react';
import {
  AccessibilityInfo,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
  useWindowDimensions,
} from 'react-native';
import { denyLabel, inputFields, requestTitle, visible } from '../present.ts';
import type { Answer, OpenRequest } from '../protocol.ts';
import { Button } from '../ui/common.tsx';
import { Icon } from '../ui/Icon.tsx';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';

/** A second tap meant for what was here before must not press what replaced it. */
export const ARM_MS = 500;

export function RequestCard({
  request,
  agent,
  where,
  count,
  live,
  sending,
  reason,
  answer,
}: {
  request: OpenRequest;
  agent: string;
  /** Project and thread. */
  where: string;
  count: number;
  live: boolean;
  /** The answer on its way, until the computer has taken it. */
  sending: Answer['kind'] | undefined;
  /** Text that goes with a denial, if the user typed one. */
  reason: string | undefined;
  answer: (answer: Answer) => void;
}) {
  const shownAt = useRef(Date.now());
  const title = requestTitle(request, agent);
  // A request can come while the reader is anywhere on the screen.
  useEffect(() => AccessibilityInfo.announceForAccessibility(title), [title]);
  const open = live && !sending;
  // A written answer and a selection replace one another.
  const [answers, setAnswers] = useState<(string | string[])[]>([]);
  const { height, fontScale } = useWindowDimensions();
  const [more, setMore] = useState(false);
  const size = useRef({ box: 0, content: 0 });
  const questions = request.kind === 'question' ? request.questions : [];
  const fields = request.kind === 'permission' ? inputFields(request.input) : [];
  // Claude repeats the input's own description. Say it once.
  const description =
    request.kind === 'permission' && request.description ? visible(request.description) : null;
  const extra = fields.some((field) => field.value === description) ? null : description;
  const choices = questions.map((_, i) => {
    const value = answers[i];
    if (typeof value !== 'string') return value ?? [];
    const text = value.trim();
    return text && !text.includes('\0') ? [text] : [];
  });
  const ready = choices.every((labels) => labels.length > 0);
  const answered = choices.filter((labels) => labels.length > 0).length;

  const send = (value: Answer) => {
    if (Date.now() - shownAt.current >= ARM_MS) answer(value);
  };

  function write(question: number, text: string) {
    setAnswers((old) => {
      const next = [...old];
      next[question] = text;
      return next;
    });
  }

  function choose(question: number, label: string, many: boolean) {
    setAnswers((old) => {
      const next = [...old];
      const value = old[question];
      const held = Array.isArray(value) ? value : [];
      next[question] = held.includes(label)
        ? held.filter((other) => other !== label)
        : many
          ? [...held, label]
          : [label];
      return next;
    });
  }

  const overflows = (scrolled: number) =>
    setMore(size.current.content - size.current.box - scrolled > 8);

  return (
    <View style={[styles.card, { maxHeight: height * 0.6 }]}>
      <ScrollView
        style={styles.scroll}
        keyboardShouldPersistTaps="handled"
        contentContainerStyle={styles.content}
        persistentScrollbar
        indicatorStyle="white"
        scrollEventThrottle={32}
        onLayout={(event) => {
          size.current.box = event.nativeEvent.layout.height;
          overflows(0);
        }}
        onContentSizeChange={(_, content) => {
          size.current.content = content;
          overflows(0);
        }}
        onScroll={(event) => overflows(event.nativeEvent.contentOffset.y)}
      >
        {/* Inside the scroll, so that large text leaves the buttons on screen. */}
        {/* The heading is capped, so that large text leaves room for what gets allowed. */}
        <View>
          <Text accessibilityRole="header" maxFontSizeMultiplier={CHROME_SCALE} style={type.title}>
            {title}
          </Text>
          <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>
            {where}
            {count > 1 ? ` · 1 of ${count}` : ''}
          </Text>
        </View>
        {request.kind === 'permission' ? (
          <>
            {/* The input before its description: the input is what gets allowed. */}
            <View style={styles.input}>
              {fields.map((field, i) => (
                <View key={i}>
                  {field.name ? <Text style={type.small}>{field.name}</Text> : null}
                  <Text selectable style={type.code}>
                    {field.value}
                  </Text>
                </View>
              ))}
            </View>
            {extra ? <Text style={type.body}>{extra}</Text> : null}
          </>
        ) : (
          questions.map((question, i) => (
            <View key={i} style={styles.question}>
              {question.header && question.header.trim() !== question.text.trim() ? (
                <Text style={type.small}>{visible(question.header)}</Text>
              ) : null}
              <Text style={type.body}>{visible(question.text)}</Text>
              {question.options.length > 0 ? (
                <Text style={type.small}>
                  {question.allow_custom_answer
                    ? 'Choose one or write your own answer'
                    : question.multi_select
                      ? 'Choose one or more'
                      : 'Choose one'}
                </Text>
              ) : null}
              {question.allow_custom_answer ? (
                <TextInput
                  accessibilityLabel={visible(question.text)}
                  placeholder="Your answer"
                  placeholderTextColor={colors.muted}
                  keyboardAppearance="dark"
                  selectionColor={colors.link}
                  editable={open}
                  value={typeof answers[i] === 'string' ? answers[i] : ''}
                  onChangeText={(text) => write(i, text)}
                  style={[type.body, styles.input, styles.answer]}
                />
              ) : null}
              {question.options.map((option) => {
                const on = Array.isArray(answers[i]) && answers[i].includes(option.label);
                return (
                  <Pressable
                    key={option.label}
                    accessibilityRole={question.multi_select ? 'checkbox' : 'radio'}
                    accessibilityState={{ checked: on, disabled: !open }}
                    accessibilityLabel={visible(
                      [option.label, option.description].filter(Boolean).join(', '),
                    )}
                    disabled={!open}
                    onPress={() => choose(i, option.label, question.multi_select)}
                    style={[styles.option, on && styles.on]}
                  >
                    <Icon
                      name={
                        question.multi_select
                          ? on
                            ? 'checkbox'
                            : 'square-outline'
                          : on
                            ? 'radio-button-on'
                            : 'radio-button-off'
                      }
                      size={20}
                      color={on ? colors.link : colors.muted}
                    />
                    <View style={styles.optionText}>
                      <Text style={type.body}>{visible(option.label)}</Text>
                      {option.description && option.description.trim() !== option.label.trim() ? (
                        <Text style={type.small}>{visible(option.description)}</Text>
                      ) : null}
                    </View>
                  </Pressable>
                );
              })}
            </View>
          ))
        )}
      </ScrollView>
      {more ? (
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={[type.small, styles.more]}>
          Scroll to read all of it ↓
        </Text>
      ) : null}
      {questions.length > 1 ? (
        <Text accessibilityLiveRegion="polite" maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>
          {answered} of {questions.length} answered
        </Text>
      ) : null}
      {live ? null : (
        <Text
          maxFontSizeMultiplier={CHROME_SCALE}
          style={[type.small, { color: colors.warning }]}
        >
          Answers wait until this thread is up to date.
        </Text>
      )}
      {/* Large text needs the whole width for each button. */}
      <View style={[styles.buttons, fontScale > 1.3 && styles.stacked]}>
        <Button
          label={sending === 'deny' ? 'Sending…' : denyLabel(request.deny_text, reason)}
          tone="danger"
          disabled={!open}
          style={fontScale > 1.3 ? null : styles.grow}
          onPress={() => send({ kind: 'deny', ...(reason ? { message: reason } : {}) })}
        />
        <Button
          label={
            sending && sending !== 'deny'
              ? 'Sending…'
              : request.kind === 'permission'
                ? 'Allow once'
                : 'Answer'
          }
          tone="primary"
          disabled={!open || !ready}
          style={fontScale > 1.3 ? null : styles.grow}
          onPress={() =>
            send(request.kind === 'permission' ? { kind: 'allow' } : { kind: 'choices', choices })
          }
        />
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  card: {
    flexShrink: 1,
    gap: 8,
    padding: 16,
    borderRadius: 26,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff26',
    backgroundColor: colors.raised,
  },
  scroll: { flexGrow: 0, flexShrink: 1 },
  content: { gap: 10 },
  input: { gap: 8, padding: 12, borderRadius: 14, backgroundColor: colors.background },
  question: { gap: 6 },
  answer: { minHeight: 44 },
  option: {
    minHeight: 44,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingHorizontal: 12,
    paddingVertical: 8,
    borderRadius: 14,
    backgroundColor: colors.background,
  },
  optionText: { flex: 1 },
  on: { backgroundColor: colors.chosen },
  more: { textAlign: 'center' },
  buttons: { flexDirection: 'row', gap: 8 },
  stacked: { flexDirection: 'column-reverse' },
  grow: { flex: 1 },
});
