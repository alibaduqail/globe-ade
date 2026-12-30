// The few pieces every screen uses.

import { useIsFocused } from '@react-navigation/native';
import { useEffect, useState, type ReactNode } from 'react';
import {
  AccessibilityInfo,
  BackHandler,
  Keyboard,
  Pressable,
  StyleSheet,
  Text,
  TextInput,
  View,
  type StyleProp,
  type ViewStyle,
} from 'react-native';
import { spaceColors } from '../present.ts';
import type { Line } from '../present-connect.ts';
import type { Space } from '../protocol.ts';
import { Icon, type IconName } from './Icon.tsx';
import { CHROME_SCALE, colors, type } from './theme.ts';

export function Button({
  label,
  onPress,
  tone = 'plain',
  disabled = false,
  hint,
  style,
}: {
  label: string;
  onPress: () => void;
  tone?: 'plain' | 'primary' | 'danger' | 'warning' | 'quiet';
  disabled?: boolean;
  hint?: string;
  style?: StyleProp<ViewStyle>;
}) {
  const [back, color] = {
    plain: [colors.chosen, colors.text],
    primary: [colors.tint, '#ffffff'],
    danger: [colors.chosen, colors.danger],
    warning: [colors.warning, colors.onBadge],
    quiet: ['transparent', colors.link],
  }[tone] as [string, string];
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityHint={hint}
      accessibilityState={{ disabled }}
      disabled={disabled}
      onPress={onPress}
      style={({ pressed }) => [
        styles.button,
        { backgroundColor: back, opacity: disabled ? 0.4 : pressed ? 0.7 : 1 },
        style,
      ]}
    >
      <Text maxFontSizeMultiplier={CHROME_SCALE} style={[styles.buttonText, { color }]}>
        {label}
      </Text>
    </Pressable>
  );
}

/** A button that is only an icon. `label` is what VoiceOver says. */
export function IconButton({
  label,
  icon,
  onPress,
  onPressIn,
  size = 18,
  color = colors.muted,
  back,
  disabled = false,
  dimmed = false,
}: {
  label: string;
  icon: IconName;
  onPress: () => void;
  onPressIn?: () => void;
  size?: number;
  color?: string;
  /** The color of the circle behind it, if it has one. */
  back?: string;
  disabled?: boolean;
  /** Looks disabled and still takes a press, which has to check for itself. */
  dimmed?: boolean;
}) {
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={label}
      accessibilityState={{ disabled: disabled || dimmed }}
      disabled={disabled}
      // The circle is smaller than a finger.
      hitSlop={6}
      onPressIn={onPressIn}
      onPress={onPress}
      style={({ pressed }) => [
        styles.iconButton,
        back !== undefined && { backgroundColor: back },
        { opacity: disabled || dimmed ? 0.4 : pressed ? 0.6 : 1 },
      ]}
    >
      <Icon name={icon} size={size} color={color} />
    </Pressable>
  );
}

/** Floats over the end of a list that was scrolled away from its newest row. */
export function JumpButton({ label, press }: { label: string; press: () => void }) {
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={label}
      onPress={press}
      style={styles.jump}
    >
      <Icon name="chevron-down" size={20} color={colors.text} />
    </Pressable>
  );
}

/** The list can scroll its search field offscreen. Keep Back on the screen itself. */
export function useSearchBack(active: boolean, close: () => void) {
  const focused = useIsFocused();
  useEffect(() => {
    if (!focused || !active) return;
    // Android normally gives Back to the keyboard first.
    const back = BackHandler.addEventListener('hardwareBackPress', () => {
      if (Keyboard.isVisible()) Keyboard.dismiss();
      else close();
      return true;
    });
    return () => back.remove();
  }, [focused, active, close]);
}

/** A field that narrows the list it belongs to. */
export function FindField({
  label,
  text,
  write,
  close,
}: {
  label: string;
  text: string;
  write: (text: string) => void;
  /** For a field that comes on demand: it takes the keyboard, and this removes it. */
  close?: () => void;
}) {
  return (
    <View style={styles.find}>
      <Icon name="search" size={18} color={colors.text} />
      <TextInput
        accessibilityLabel={label}
        maxFontSizeMultiplier={CHROME_SCALE}
        placeholder={label}
        placeholderTextColor={colors.muted}
        value={text}
        onChangeText={write}
        autoFocus={!!close}
        autoCapitalize="none"
        autoCorrect={false}
        clearButtonMode={close ? 'never' : 'while-editing'}
        keyboardAppearance="dark"
        returnKeyType="done"
        selectionColor={colors.link}
        style={styles.findText}
      />
      {close ? (
        <IconButton label="Close the search" icon="close" size={20} onPress={close} />
      ) : null}
    </View>
  );
}

/** The space's symbol on its gradient. */
export function SpaceBadge({ space, size = 20 }: { space?: Space; size?: number }) {
  const { top, bottom } = spaceColors(space?.colors);
  return (
    <View
      accessibilityElementsHidden
      importantForAccessibility="no-hide-descendants"
      style={[
        styles.badge,
        {
          width: size,
          height: size,
          borderRadius: size / 3.5,
          experimental_backgroundImage: `linear-gradient(160deg, ${top}, ${bottom})`,
        },
      ]}
    >
      <Text
        allowFontScaling={false}
        numberOfLines={1}
        style={[styles.badgeText, { fontSize: size * 0.46 }]}
      >
        {space?.symbol}
      </Text>
    </View>
  );
}

/** What a chip shows: a word or two, and that more choices are behind it. */
export function ChipFace({ mark, label, color }: { mark?: ReactNode; label: string; color?: string }) {
  return (
    <View style={styles.chip}>
      {mark}
      <Text
        maxFontSizeMultiplier={CHROME_SCALE}
        numberOfLines={1}
        style={[styles.chipText, color !== undefined && { color }]}
      >
        {label}
      </Text>
      <Icon name="chevron-down" size={13} color={color} />
    </View>
  );
}

/** Something the user should know, said aloud to VoiceOver as it appears. */
export function Notice({
  text,
  tone = 'plain',
  children,
}: {
  text: string;
  tone?: 'plain' | 'warning';
  children?: ReactNode;
}) {
  useEffect(() => AccessibilityInfo.announceForAccessibility(text), [text]);
  const warning = tone === 'warning';
  return (
    <View style={[styles.notice, warning && styles.warning]}>
      {warning ? <Icon name="warning-outline" color={colors.warning} /> : null}
      <Text
        maxFontSizeMultiplier={CHROME_SCALE}
        style={[styles.noticeText, warning && { color: colors.warning }]}
      >
        {text}
      </Text>
      {children}
    </View>
  );
}

/** How long a wait can last before it looks stuck. */
const LATE = 4_000;

/** Whether `waiting` has been so for a few seconds. */
function useLate(waiting: boolean): boolean {
  const [late, setLate] = useState(false);
  useEffect(() => {
    setLate(false);
    if (!waiting) return;
    const timer = setTimeout(() => setLate(true), LATE);
    return () => clearTimeout(timer);
  }, [waiting]);
  return waiting && late;
}

/** Says that what is shown may be old, and since when. */
export function ConnectionStrip({
  line,
  patient = false,
  retry,
  account,
}: {
  /** What stands in the way. `null` if this screen is up to date. */
  line: Line | null;
  patient?: boolean;
  retry: () => void;
  /** Opens Globe Connect, where the person has something to do. */
  account: () => void;
}) {
  const late = useLate(!!line && patient);
  if (!line || (patient && !late)) return null;
  return (
    <Notice text={line.text} tone={line.tone}>
      {line.action ? (
        <Button
          label={line.action === 'retry' ? 'Try now' : 'Look'}
          tone="quiet"
          onPress={line.action === 'retry' ? retry : account}
          style={styles.retry}
        />
      ) : null}
    </Notice>
  );
}

const styles = StyleSheet.create({
  jump: {
    position: 'absolute',
    alignSelf: 'center',
    bottom: 10,
    width: 44,
    height: 44,
    borderRadius: 22,
    alignItems: 'center',
    justifyContent: 'center',
    backgroundColor: colors.floating,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff2e',
  },
  find: {
    minHeight: 48,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingLeft: 16,
    paddingRight: 8,
    borderRadius: 24,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff26',
    backgroundColor: colors.raised,
  },
  findText: { flex: 1, minHeight: 44, fontSize: 16, color: colors.text },
  button: {
    minHeight: 44,
    minWidth: 44,
    paddingHorizontal: 18,
    paddingVertical: 8,
    borderRadius: 22,
    alignItems: 'center',
    justifyContent: 'center',
  },
  buttonText: { fontSize: 16, fontWeight: '600', textAlign: 'center' },
  iconButton: {
    width: 34,
    height: 34,
    borderRadius: 17,
    alignItems: 'center',
    justifyContent: 'center',
  },
  badge: { alignItems: 'center', justifyContent: 'center', overflow: 'hidden' },
  badgeText: { color: colors.onBadge, fontWeight: '700' },
  chip: {
    minHeight: 34,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 12,
    borderRadius: 17,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    backgroundColor: colors.raised,
  },
  chipText: { flexShrink: 1, fontSize: 14, fontWeight: '600', color: colors.muted },
  notice: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingHorizontal: 14,
    paddingVertical: 10,
    borderRadius: 18,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    backgroundColor: colors.raised,
  },
  warning: { borderColor: colors.warningLine, backgroundColor: colors.warningBack },
  noticeText: { ...type.small, flex: 1, fontWeight: '500' },
  retry: { marginVertical: -8, marginRight: -8, paddingHorizontal: 10 },
});
