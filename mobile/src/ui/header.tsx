// Buttons at the right end of the navigation bar. iOS draws them itself, with
// SF Symbols and its own menus. Android gets the app's own buttons.

import type { NativeStackHeaderItem } from '@react-navigation/native-stack';
import { Platform, StyleSheet, Text, View } from 'react-native';
import { IconButton } from './common.tsx';
import { Icon, type IconName } from './Icon.tsx';
import { Menu, type MenuItem } from './Menu.tsx';
import { colors } from './theme.ts';

type SFSymbol = Extract<
  NonNullable<Extract<NativeStackHeaderItem, { type: 'button' }>['icon']>,
  { type: 'sfSymbol' }
>['name'];

export type HeaderAction = {
  label: string;
  /** The icon on iOS, and on Android. */
  icon: [SFSymbol, IconName];
} & ({ onPress: () => void } | { menu: Omit<MenuItem, 'mark'>[] });

/** iOS centers a title. A tab's belongs at the left, like a name on a page. */
export const pageTitle = (title: string) => ({
  title: Platform.OS === 'ios' ? '' : title,
  unstable_headerLeftItems: () => [
    {
      type: 'custom' as const,
      hidesSharedBackground: true,
      element: (
        <Text accessibilityRole="header" maxFontSizeMultiplier={1.3} style={styles.title}>
          {title}
        </Text>
      ),
    },
  ],
});

/** The type is inferred, because the stack's header and the tabs' name theirs differently. */
export function headerActions(actions: HeaderAction[]) {
  return {
    unstable_headerRightItems: () =>
      actions.map((action) => {
        const shared = {
          label: action.label,
          accessibilityLabel: action.label,
          icon: { type: 'sfSymbol', name: action.icon[0] } as const,
          tintColor: colors.text,
        };
        if (!('menu' in action)) {
          return { ...shared, type: 'button' as const, onPress: action.onPress };
        }
        return {
          ...shared,
          type: 'menu' as const,
          menu: {
            items: action.menu.map((item) => ({
              type: 'action' as const,
              label: item.label,
              description: item.detail,
              state: item.on ? ('on' as const) : undefined,
              disabled: !item.onPress,
              onPress: item.onPress ?? (() => {}),
            })),
          },
        };
      }),
    headerRight: () => (
      <View style={styles.row}>
        {actions.map((action) =>
          'menu' in action ? (
            <Menu key={action.label} label={action.label} items={action.menu} style={styles.button}>
              <Icon name={action.icon[1]} size={22} color={colors.text} />
            </Menu>
          ) : (
            <IconButton
              key={action.label}
              label={action.label}
              icon={action.icon[1]}
              size={22}
              color={colors.text}
              onPress={action.onPress}
            />
          ),
        )}
      </View>
    ),
  };
}

const styles = StyleSheet.create({
  title: { fontSize: 20, fontWeight: '800', letterSpacing: -0.4, color: colors.text },
  row: { flexDirection: 'row', alignItems: 'center', gap: 10 },
  button: { width: 34, height: 34, alignItems: 'center', justifyContent: 'center' },
});
