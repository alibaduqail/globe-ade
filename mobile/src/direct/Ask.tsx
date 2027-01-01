// A permission request or a question of the open thread. The caller keys this
// by the whole request, so a finger already down on an older one does nothing.

import { useEffect, useMemo, useRef, useState } from 'react';
import {
  AccessibilityInfo, Pressable, ScrollView, StyleSheet, Text, TextInput, View, useWindowDimensions,
} from 'react-native';
import { visible } from '../present.ts';
import { Button } from '../ui/common.tsx';
import { Icon } from '../ui/Icon.tsx';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { FEEDBACK_BYTES, feedbackProblem, type Asked } from './client.ts';
import { readAnswers, type Answers } from './projection.ts';
import { answered, approvalTitle, questionHint, review, type Review } from './review.ts';

/** A second tap meant for what was here before must not press what replaced it. */
const ARM_MS = 500;

export function AskCard({
  asked,
  sending,
  kept,
  keep,
  answer,
}: {
  asked: Asked;
  sending: boolean;
  /** What was typed here before the card was last drawn. */
  kept: Answers;
  keep: (given: Answers) => void;
  answer: (given: 'accept' | 'decline' | Answers, feedback?: string) => void;
}) {
  const { request, count, problem } = asked;
  const shownAt = useRef(Date.now());
  const [given, setGiven] = useState<Answers>(kept);
  const [folded, setFolded] = useState(false);
  const [instead, setInstead] = useState('');
  const [expanded, setExpanded] = useState(false);
  const prompt = request.kind === 'approval' ? request.prompt : '';
  const reason = request.kind === 'approval' ? request.reason : '';
  const shown = useMemo(() => review(prompt, expanded ? null : undefined), [prompt, expanded]);
  const why = useMemo(() => reason ? review(reason, expanded ? null : undefined) : null, [reason, expanded]);
  const preview = shown.hidden > 0 || !!why?.hidden;
  const { height } = useWindowDimensions();
  const questions = request.kind === 'question' ? request.questions : [];
  const title =
    request.kind === 'approval'
      ? approvalTitle(request.requestKind)
      : questions.length > 1 ? `The agent asks ${questions.length} questions` : 'The agent asks';
  const where = count > 1 ? `Needs you · 1 of ${count}` : 'Needs you';
  useEffect(() => AccessibilityInfo.announceForAccessibility(`${where}. ${title}`), [where, title]);
  const open = !sending && !problem;
  const send = (value: 'accept' | 'decline' | Answers, feedback?: string) => {
    if (value === 'accept' && (preview || instead.trim())) return;
    if (open && Date.now() - shownAt.current >= ARM_MS) answer(value, feedback);
  };
  const takesFeedback = request.kind === 'approval' && request.feedback && request.decisions.includes('decline');
  const insteadProblem = instead.trim() ? feedbackProblem(instead) : '';
  const change = (next: (old: Answers) => Answers) =>
    setGiven((old) => {
      const value = next(old);
      keep(value);
      return value;
    });

  function choose(question: string, value: string, multiple: boolean) {
    change((old) => {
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

  if (folded) {
    return (
      <Pressable
        accessibilityRole="button"
        accessibilityLabel={`${where}. ${title}. Show the request`}
        onPress={() => setFolded(false)}
        style={[styles.card, styles.folded]}
      >
        <Icon name="chevron-up" size={18} color={colors.warning} />
        <Text numberOfLines={1} maxFontSizeMultiplier={CHROME_SCALE} style={[type.label, styles.grow]}>
          {title}
        </Text>
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>Show</Text>
      </Pressable>
    );
  }

  const done = answered(questions, given);
  return (
    <View style={[styles.card, { maxHeight: height * 0.6 }]}>
      <ScrollView
        style={styles.scroll}
        contentContainerStyle={styles.content}
        keyboardShouldPersistTaps="handled"
        persistentScrollbar
        indicatorStyle="white"
      >
        <View style={styles.top}>
          <View style={styles.grow}>
            <Text maxFontSizeMultiplier={CHROME_SCALE} style={[type.small, { color: colors.warning }]}>{where}</Text>
            <Text accessibilityRole="header" maxFontSizeMultiplier={CHROME_SCALE} style={type.title}>
              {title}
            </Text>
          </View>
          <Button label="Hide" tone="quiet" hint="Shows the chat behind the request" onPress={() => setFolded(true)} />
        </View>
        {request.kind === 'approval' ? (
          <>
            <Approval shown={shown} why={why} />
            {preview ? (
              <Button
                label="Show full request before allowing"
                tone="quiet"
                onPress={() => {
                  shownAt.current = Date.now();
                  setExpanded(true);
                }}
              />
            ) : null}
            {takesFeedback ? (
              <>
                <TextInput
                  accessibilityLabel="What the agent should do instead, sent with Decline"
                  placeholder="What to do instead (optional, sent with Decline)"
                  placeholderTextColor={colors.muted}
                  keyboardAppearance="dark"
                  selectionColor={colors.link}
                  editable={open}
                  multiline
                  maxLength={FEEDBACK_BYTES}
                  value={instead}
                  onChangeText={setInstead}
                  style={[type.body, styles.input, styles.answer]}
                />
                {insteadProblem ? <Text style={[type.small, { color: colors.warning }]}>{insteadProblem}</Text> : null}
              </>
            ) : null}
          </>
        ) : (
          questions.map((question) => {
            const held = given[question.id];
            const hint = questionHint(question);
            const header = visible(question.header.trim());
            const text = visible(question.text);
            return (
              <View key={question.id} style={styles.question}>
                {header && header !== text.trim() ? <Text style={type.small}>{header}</Text> : null}
                <Text style={type.body}>{text}</Text>
                {hint ? <Text style={type.small}>{hint}</Text> : null}
                {question.options.map((option) => {
                  const on = held?.selected?.includes(option.value) ?? false;
                  const icon = question.multiple
                    ? on ? 'checkbox' : 'square-outline'
                    : on ? 'radio-button-on' : 'radio-button-off';
                  return (
                    <Pressable
                      key={option.value}
                      accessibilityRole={question.multiple ? 'checkbox' : 'radio'}
                      accessibilityState={{ checked: on, disabled: !open }}
                      accessibilityLabel={visible([option.label, option.detail].filter(Boolean).join(', '))}
                      disabled={!open}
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
                    accessibilityLabel={`Your answer to: ${text}`}
                    placeholder={question.options.length ? 'Or write your own answer' : 'Your answer'}
                    placeholderTextColor={colors.muted}
                    keyboardAppearance="dark"
                    selectionColor={colors.link}
                    editable={open}
                    multiline
                    value={held?.text ?? ''}
                    onChangeText={(typed) => change((old) => ({ ...old, [question.id]: { text: typed } }))}
                    style={[type.body, styles.input, styles.answer]}
                  />
                ) : null}
              </View>
            );
          })
        )}
      </ScrollView>
      {problem ? (
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={[type.small, { color: colors.warning }]}>
          {problem}
        </Text>
      ) : request.kind === 'approval' ? (
        <View style={styles.buttons}>
          {request.decisions.map((decision) => {
            const words = decision === 'decline' && takesFeedback && instead.trim() ? instead : '';
            return (
              <Button
                key={decision}
                label={sending ? 'Sending…' : decision === 'accept' ? 'Allow once' : words ? 'Decline and send' : 'Decline'}
                tone={decision === 'accept' ? 'primary' : 'danger'}
                disabled={!open || (!!words && !!insteadProblem) || (decision === 'accept' && (preview || !!instead.trim()))}
                style={styles.grow}
                onPress={() => send(decision, words)}
              />
            );
          })}
        </View>
      ) : (
        <>
          {questions.length > 1 ? (
            <Text accessibilityLiveRegion="polite" maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>
              {done} of {questions.length} answered
            </Text>
          ) : null}
          <Button
            label={sending ? 'Sending…' : questions.length > 1 ? 'Send answers' : 'Send answer'}
            tone="primary"
            disabled={!open || !readAnswers(questions, given)}
            onPress={() => send(given)}
          />
        </>
      )}
    </View>
  );
}

function Approval({ shown, why }: { shown: Review; why: Review | null }) {
  const hiddenValues = shown.redacted + (why?.redacted ?? 0);
  return (
    <>
      <Text selectable style={[type.code, styles.input]}>{shown.head}</Text>
      {shown.hidden > 0 ? (
        <>
          <Text style={[type.small, { color: colors.warning }]}>
            {shown.hidden.toLocaleString()} {shown.hidden === 1 ? 'character' : 'characters'} in the middle
            {shown.hidden === 1 ? ' is' : ' are'} not shown. It ends with:
          </Text>
          <Text selectable style={[type.code, styles.input]}>{shown.tail}</Text>
        </>
      ) : null}
      {hiddenValues > 0 ? (
        <Text style={type.small}>
          {hiddenValues === 1 ? 'A value that looks secret is' : `${hiddenValues} values that look secret are`} hidden.
          Globe on the computer shows everything.
        </Text>
      ) : null}
      {why ? <Text style={type.small}>{why.head}{why.hidden ? '…' + why.tail : ''}</Text> : null}
    </>
  );
}

const styles = StyleSheet.create({
  card: {
    flexShrink: 1, gap: 8, padding: 16, borderRadius: 26,
    borderWidth: StyleSheet.hairlineWidth, borderColor: '#ffffff26', backgroundColor: colors.raised,
  },
  folded: { minHeight: 48, flexDirection: 'row', alignItems: 'center', gap: 10, paddingVertical: 8 },
  scroll: { flexGrow: 0, flexShrink: 1 },
  content: { gap: 10 },
  top: { flexDirection: 'row', alignItems: 'flex-start', gap: 8 },
  input: { minHeight: 44, padding: 12, borderRadius: 14, backgroundColor: colors.background },
  answer: { maxHeight: 140 },
  question: { gap: 6 },
  option: {
    minHeight: 44, flexDirection: 'row', alignItems: 'center', gap: 10,
    paddingHorizontal: 12, paddingVertical: 8, borderRadius: 14, backgroundColor: colors.background,
  },
  on: { backgroundColor: colors.chosen },
  buttons: { flexDirection: 'row', gap: 8 },
  grow: { flex: 1 },
});
