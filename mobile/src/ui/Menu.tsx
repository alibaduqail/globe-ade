// A button that opens a list of choices next to itself.
// ponytail: drawn in JS, so it has no Liquid Glass. A native menu needs another
// native module and a new build of the app.

import { useRef, useState, type ReactNode } from 'react';
import {
  Modal,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
  useWindowDimensions,
  type StyleProp,
  type ViewInstance,
  type ViewStyle,
} from 'react-native';
import { Icon } from './Icon.tsx';
import { useReduceMotion } from './phone.ts';
import { CHROME_SCALE, colors, type } from './theme.ts';

export type MenuItem = {
  label: string;
  detail?: string;
  /** The current choice, in a menu that has one. */
  on?: boolean;
  /** Drawn before the label. */
  mark?: ReactNode;
  warn?: boolean;
  /** A line without one only tells something. */
  onPress?: () => void;
};

const WIDTH = 260;
const EDGE = 12;

export function Menu({
  items,
  label,
  hint,
  style,
  children,
}: {
  items: MenuItem[];
  /** What VoiceOver says for the button. */
  label: string;
  hint?: string;
  style?: StyleProp<ViewStyle>;
  children: ReactNode;
}) {
  const button = useRef<ViewInstance>(null);
  const [at, setAt] = useState<{ x: number; y: number; width: number; height: number } | null>(null);
  const window = useWindowDimensions();
  const reduce = useReduceMotion();
  const close = () => setAt(null);

  function open() {
    button.current?.measureInWindow((x, y, width, height) => setAt({ x, y, width, height }));
  }

  // Above the button when it is in the lower half, where the thumb already is.
  const above = at !== null && at.y + at.height / 2 > window.height / 2;
  const place: ViewStyle = at
    ? {
        left: Math.max(EDGE, Math.min(at.x, window.width - WIDTH - EDGE)),
        maxHeight: (above ? at.y : window.height - at.y - at.height) - 60,
        ...(above ? { bottom: window.height - at.y + 6 } : { top: at.y + at.height + 6 }),
      }
    : {};
  return (
    <>
      <Pressable
        ref={button}
        accessibilityRole="button"
        accessibilityLabel={label}
        accessibilityHint={hint}
        accessibilityState={{ expanded: at !== null }}
        hitSlop={6}
        onPress={open}
        style={({ pressed }) => [style, pressed && styles.pressed]}
      >
        {children}
      </Pressable>
      <Modal
        transparent
        statusBarTranslucent
        visible={at !== null}
        animationType={reduce ? 'none' : 'fade'}
        onRequestClose={close}
      >
        <Pressable accessibilityLabel="Close the menu" onPress={close} style={styles.behind} />
        <View accessibilityViewIsModal onAccessibilityEscape={close} style={[styles.menu, place]}>
          <ScrollView bounces={false} contentContainerStyle={styles.items}>
            {items.map((item, index) => (
              <Pressable
                key={index}
                accessibilityRole={item.on === undefined ? 'button' : 'radio'}
                accessibilityState={{ checked: item.on, disabled: !item.onPress }}
                accessibilityLabel={[item.warn && 'Warning', item.label, item.detail]
                  .filter(Boolean)
                  .join('. ')}
                disabled={!item.onPress}
                onPress={() => {
                  close();
                  item.onPress?.();
                }}
                style={({ pressed }) => [styles.item, pressed && styles.held]}
              >
                <View style={styles.check}>
                  {item.on ? <Icon name="checkmark" size={18} color={colors.text} /> : null}
                </View>
                {item.mark}
                <View style={styles.text}>
                  <Text
                    maxFontSizeMultiplier={CHROME_SCALE}
                    style={[type.label, item.warn && { color: colors.warning }]}
                  >
                    {item.label}
                  </Text>
                  {item.detail ? (
                    <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>
                      {item.detail}
                    </Text>
                  ) : null}
                </View>
              </Pressable>
            ))}
          </ScrollView>
        </View>
      </Modal>
    </>
  );
}

const styles = StyleSheet.create({
  pressed: { opacity: 0.6 },
  behind: { position: 'absolute', inset: 0, backgroundColor: '#00000059' },
  menu: {
    position: 'absolute',
    width: WIDTH,
    borderRadius: 26,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff2e',
    backgroundColor: colors.floating,
    overflow: 'hidden',
  },
  items: { padding: 8 },
  item: {
    minHeight: 44,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingVertical: 8,
    paddingRight: 12,
    borderRadius: 18,
  },
  held: { backgroundColor: '#ffffff14' },
  check: { width: 26, alignItems: 'flex-end' },
  text: { flex: 1, gap: 1 },
});
