// Where a prompt is written: one line while it is empty and at rest, and a
// taller card with the model's name while it is in use.

import { useState, type ReactNode, type Ref } from 'react';
import {
  Pressable,
  StyleSheet,
  Text,
  TextInput,
  View,
  type TextInputInstance,
} from 'react-native';
import { effortName, modelName } from '../present.ts';
import type { ModelGroup, Settings } from '../protocol.ts';
import { IconButton } from './common.tsx';
import { AgentLogo, Icon } from './Icon.tsx';
import { CHROME_SCALE, colors, type } from './theme.ts';

export function Composer({
  label = 'Prompt',
  text,
  write,
  placeholder,
  groups = [],
  settings = null,
  changeModel,
  send,
  field,
  children,
}: {
  /** What VoiceOver calls the field. */
  label?: string;
  text: string;
  write: (text: string) => void;
  placeholder: string;
  groups?: ModelGroup[];
  /** A post has none, and then no model to choose. */
  settings?: Settings | null;
  /** Opens the sheet with the models. */
  changeModel?: () => void;
  /**
   * `press` reads the field and does nothing when it is empty. The screen can be
   * drawn a moment behind the field, and must not swallow a tap for that.
   */
  send: { label: string; disabled: boolean; press: () => void };
  /** The text field, for a screen that focuses it. */
  field?: Ref<TextInputInstance>;
  /** A control beside the send button, such as Stop. */
  children?: ReactNode;
}) {
  const [focused, setFocused] = useState(false);
  const open = focused || text.length > 0;
  const empty = !text.trim();
  const model = settings && modelName(groups, settings.model);
  const effort = settings && effortName(groups, settings);
  return (
    // Only the direction changes, so that the field keeps its focus.
    <View style={[styles.box, open ? styles.open : styles.closed]}>
      <TextInput
        ref={field}
        accessibilityLabel={label}
        maxFontSizeMultiplier={CHROME_SCALE}
        placeholder={placeholder}
        placeholderTextColor={colors.muted}
        value={text}
        onChangeText={write}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        multiline
        keyboardAppearance="dark"
        selectionColor={colors.link}
        style={[styles.input, open ? null : styles.grow]}
      />
      <View style={[styles.controls, open && styles.apart]}>
        {settings ? (
          <Pressable
            accessibilityRole="button"
            accessibilityLabel={`Model ${model}, effort ${effort ?? 'none'}. Change.`}
            hitSlop={4}
            onPress={changeModel}
            style={({ pressed }) => [styles.model, pressed && { opacity: 0.6 }]}
          >
            <AgentLogo provider={settings.model.provider} />
            {open ? (
              <Text maxFontSizeMultiplier={CHROME_SCALE} numberOfLines={1} style={styles.name}>
                {model}
                {effort ? <Text style={styles.effort}>{`  ${effort}`}</Text> : null}
              </Text>
            ) : null}
            <Icon name="chevron-down" size={14} />
          </Pressable>
        ) : null}
        {children}
        {open || !children ? (
          <IconButton
            label={send.label}
            icon="arrow-up"
            size={20}
            color={send.disabled || empty ? colors.muted : '#ffffff'}
            back={send.disabled || empty ? colors.chosen : colors.tint}
            disabled={send.disabled}
            dimmed={empty}
            onPress={send.press}
          />
        ) : null}
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  box: {
    borderRadius: 26,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff26',
    backgroundColor: colors.raised,
  },
  closed: { flexDirection: 'row', alignItems: 'center', paddingRight: 8 },
  open: { flexDirection: 'column', paddingBottom: 8 },
  grow: { flex: 1 },
  input: {
    ...type.body,
    // A line height moves the text inside a field on iOS.
    lineHeight: undefined,
    minHeight: 48,
    maxHeight: 140,
    paddingHorizontal: 18,
    paddingTop: 14,
    paddingBottom: 12,
  },
  controls: { flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', gap: 10 },
  apart: { paddingLeft: 10, paddingRight: 8 },
  model: {
    minHeight: 34,
    flexShrink: 1,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 6,
  },
  name: { flexShrink: 1, fontSize: 14, fontWeight: '600', color: colors.text },
  effort: { fontWeight: '500', color: colors.muted },
});
