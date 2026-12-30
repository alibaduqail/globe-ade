// The pieces of a page of settings or of a first start: a large title, cards
// with rows, and a code to compare.

import { HeaderShownContext } from '@react-navigation/elements';
import { useContext, useEffect, useRef, type ReactNode } from 'react';
import {
  AccessibilityInfo,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native';
import { SafeAreaView } from 'react-native-safe-area-context';
import { spokenCode } from '../present-connect.ts';
import { Button } from './common.tsx';
import { Icon, type IconName } from './Icon.tsx';
import { CHROME_SCALE, colors, mono, type } from './theme.ts';

export const PHONE_NAME = Platform.OS === 'ios' ? 'iPhone' : 'Android phone';

/** The whole screen without its rounded ends. A header already keeps the top free. */
export function PageArea({ children }: { children: ReactNode }) {
  const header = useContext(HeaderShownContext);
  return (
    <SafeAreaView edges={header ? ['right', 'bottom', 'left'] : undefined} style={styles.screen}>
      {children}
    </SafeAreaView>
  );
}

/** A page with a large title, for one thing at a time. */
export function Page({ title, children }: { title: string; children: ReactNode }) {
  return (
    <PageArea>
      <ScrollView
        automaticallyAdjustKeyboardInsets
        contentContainerStyle={styles.page}
        keyboardShouldPersistTaps="handled"
      >
        <Text accessibilityRole="header" maxFontSizeMultiplier={CHROME_SCALE} style={styles.title}>
          {title}
        </Text>
        {children}
      </ScrollView>
    </PageArea>
  );
}

/** The name that other devices show for this phone. */
export function NameField({ text, write }: { text: string; write: (text: string) => void }) {
  return (
    <>
      <Text style={type.small}>The name of this phone, as your other devices show it</Text>
      <TextInput
        accessibilityLabel="The name of this phone"
        value={text}
        onChangeText={write}
        maxLength={64}
        keyboardAppearance="dark"
        style={styles.input}
      />
    </>
  );
}

/** A card with rows, under a heading. */
export function Section({
  title,
  foot,
  children,
}: {
  title?: string;
  foot?: string;
  children: ReactNode;
}) {
  return (
    <View style={styles.section}>
      {title ? (
        <Text accessibilityRole="header" style={styles.heading}>
          {title}
        </Text>
      ) : null}
      <View style={styles.card}>{children}</View>
      {foot ? <Text style={styles.foot}>{foot}</Text> : null}
    </View>
  );
}

/** A row of a card. With `press` it is a button. */
export function Row({
  icon,
  label,
  detail,
  tone = 'plain',
  first = false,
  more = false,
  disabled = false,
  chosen,
  hint,
  press,
}: {
  icon: IconName;
  label: string;
  detail?: string;
  tone?: 'plain' | 'link' | 'danger';
  /** The first row of a card has no line above it. */
  first?: boolean;
  /** It opens a page. */
  more?: boolean;
  disabled?: boolean;
  /** For one of several choices: whether it is the current one. */
  chosen?: boolean;
  hint?: string;
  press?: () => void;
}) {
  const color = { plain: colors.text, link: colors.link, danger: colors.danger }[tone];
  const inside = (
    <>
      <Icon name={icon} size={20} color={color} />
      <View style={styles.text}>
        <Text style={[type.label, { color }]}>{label}</Text>
        {detail ? (
          <Text accessibilityLiveRegion="polite" style={type.small}>
            {detail}
          </Text>
        ) : null}
      </View>
      {more ? <Icon name="chevron-forward" size={16} /> : null}
    </>
  );
  const line = !first && styles.line;
  if (!press) {
    return (
      <View accessible style={[styles.row, line]}>
        {inside}
      </View>
    );
  }
  return (
    <Pressable
      accessibilityRole={chosen === undefined ? 'button' : 'radio'}
      accessibilityLabel={[label, detail].filter(Boolean).join(', ')}
      accessibilityHint={hint}
      accessibilityState={{ disabled, checked: chosen }}
      disabled={disabled}
      onPress={press}
      style={({ pressed }) => [
        styles.row,
        line,
        pressed && styles.pressed,
        disabled && styles.disabled,
      ]}
    >
      {inside}
    </Pressable>
  );
}

/** A tap that was meant for what stood here before must not answer this. */
const ARM_MS = 500;

/**
 * A code and what the person says about it. The caller keys this by the code,
 * so that a finger already down on another code's button does nothing.
 */
export function Compare({
  code,
  same,
  different,
  disabled = false,
}: {
  code: string;
  same: { label: string; press: () => void };
  different: { label: string; press: () => void };
  disabled?: boolean;
}) {
  const shownAt = useRef(Date.now());
  const spoken = spokenCode(code);
  useEffect(() => AccessibilityInfo.announceForAccessibility(`The code is ${spoken}`), [spoken]);
  const armed = (press: () => void) => () => {
    if (Date.now() - shownAt.current >= ARM_MS) press();
  };
  return (
    <>
      <View accessible accessibilityLabel={`Code: ${spoken}`} style={styles.codeBox}>
        <Text
          adjustsFontSizeToFit
          maxFontSizeMultiplier={CHROME_SCALE}
          numberOfLines={1}
          style={styles.code}
        >
          {code}
        </Text>
      </View>
      <Button label={same.label} tone="primary" disabled={disabled} onPress={armed(same.press)} />
      <Button
        label={different.label}
        tone="danger"
        disabled={disabled}
        onPress={armed(different.press)}
      />
    </>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  page: { padding: 20, gap: 14 },
  title: { fontSize: 30, fontWeight: '800', letterSpacing: -0.6, color: colors.text, marginBottom: 4 },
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
  section: { marginBottom: 24 },
  heading: { ...type.small, fontWeight: '600', paddingHorizontal: 6, paddingBottom: 8 },
  card: { borderRadius: 20, overflow: 'hidden', backgroundColor: colors.raised },
  foot: { ...type.small, paddingHorizontal: 6, paddingTop: 10 },
  row: {
    minHeight: 50,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 12,
    paddingHorizontal: 16,
    paddingVertical: 12,
  },
  line: { borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.line },
  pressed: { backgroundColor: colors.chosen },
  disabled: { opacity: 0.4 },
  text: { flex: 1, gap: 2 },
  codeBox: {
    alignItems: 'center',
    paddingVertical: 22,
    paddingHorizontal: 16,
    borderRadius: 20,
    backgroundColor: colors.raised,
  },
  code: { fontFamily: mono, fontSize: 44, fontWeight: '700', color: colors.text },
});
