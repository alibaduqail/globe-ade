// The few pieces every screen uses.

import { useEffect, type ReactNode } from 'react';
import {
  AccessibilityInfo,
  Pressable,
  StyleSheet,
  Text,
  View,
  type StyleProp,
  type ViewStyle,
} from 'react-native';
import type { ClientState } from '../client.ts';
import { spaceColors, timeLabel } from '../present.ts';
import type { Space } from '../protocol.ts';
import { CHROME_SCALE, colors, type } from './theme.ts';

export function Button({
  label,
  onPress,
  tone = 'plain',
  accent,
  disabled = false,
  hint,
  style,
  maxScale = CHROME_SCALE,
}: {
  label: string;
  onPress: () => void;
  tone?: 'plain' | 'primary' | 'danger' | 'quiet';
  accent?: string;
  disabled?: boolean;
  hint?: string;
  style?: StyleProp<ViewStyle>;
  /** Lower for a place that can't grow, such as the navigation bar. */
  maxScale?: number;
}) {
  const back = {
    plain: colors.chip,
    primary: accent ?? colors.primary,
    danger: colors.chip,
    quiet: 'transparent',
  }[tone];
  const color =
    tone === 'primary' && accent ? colors.onAccent : tone === 'danger' ? colors.danger : colors.text;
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
      <Text maxFontSizeMultiplier={maxScale} style={[styles.buttonText, { color }]}>
        {label}
      </Text>
    </Pressable>
  );
}

/** The space's symbol on its gradient. */
export function SpaceBadge({ space, size = 32 }: { space?: Space; size?: number }) {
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
        style={[styles.badgeText, { fontSize: size * 0.42 }]}
      >
        {space?.symbol}
      </Text>
    </View>
  );
}

/** Something the user should know, said aloud to VoiceOver as it appears. */
export function Notice({
  text,
  tone = 'plain',
  inset = false,
  children,
}: {
  text: string;
  tone?: 'plain' | 'warning';
  /** Inside a padded page, not a strip across the screen. */
  inset?: boolean;
  children?: ReactNode;
}) {
  useEffect(() => AccessibilityInfo.announceForAccessibility(text), [text]);
  const warning = tone === 'warning';
  return (
    <View
      style={[
        styles.notice,
        inset && styles.inset,
        warning && { backgroundColor: colors.warningBack },
      ]}
    >
      <Text
        maxFontSizeMultiplier={CHROME_SCALE}
        style={[type.small, styles.noticeText, warning && { color: colors.warning }]}
      >
        {text}
      </Text>
      {children}
    </View>
  );
}

/** Says that what is shown may be old, and since when. */
export function ConnectionStrip({
  state,
  live,
  retry,
}: {
  state: ClientState;
  /** What this screen shows is up to date. */
  live: boolean;
  retry: () => void;
}) {
  const { connection, host, lastContact } = state;
  if (live) return null;
  const name = host?.name ?? 'your computer';
  const what = {
    connecting: `Connecting to ${name}…`,
    connected: 'Catching up…',
    waiting: `Can’t reach ${name}. Trying again.`,
    offline: 'This phone is offline.',
    stopped: 'Not connected.',
    refused: connection.phase === 'refused' ? connection.refusal.message : '',
  }[connection.phase];
  const since =
    lastContact && connection.phase !== 'connected'
      ? ` Last contact ${timeLabel(lastContact, Date.now())}.`
      : '';
  return (
    <Notice text={what + since} tone={connection.phase === 'connected' ? 'plain' : 'warning'}>
      {connection.phase === 'waiting' || connection.phase === 'offline' ? (
        <Button label="Try now" tone="quiet" onPress={retry} />
      ) : null}
    </Notice>
  );
}

export const styles = StyleSheet.create({
  button: {
    minHeight: 44,
    minWidth: 44,
    paddingHorizontal: 14,
    paddingVertical: 8,
    borderRadius: 12,
    alignItems: 'center',
    justifyContent: 'center',
  },
  buttonText: { fontSize: 16, fontWeight: '600', textAlign: 'center' },
  badge: { alignItems: 'center', justifyContent: 'center', overflow: 'hidden' },
  badgeText: { color: colors.onAccent, fontWeight: '700' },
  notice: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    alignItems: 'center',
    paddingHorizontal: 14,
    paddingVertical: 8,
    columnGap: 8,
    backgroundColor: colors.raised,
  },
  noticeText: { flexGrow: 1, flexShrink: 1 },
  inset: { borderRadius: 12 },
});
