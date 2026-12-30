// The native iOS sheet takes the same choices as the Android modal.
import { useState } from 'react';
import { ActionSheetIOS, Modal, Platform, Pressable, ScrollView, StyleSheet, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Button } from './common.tsx';
import { colors } from './theme.ts';

export type Action = [label: string, select: () => void, destructive?: boolean];

export function useActionSheet() {
  const [actions, setActions] = useState<Action[]>([]);
  const insets = useSafeAreaInsets();
  function show(choices: Action[]) {
    if (Platform.OS !== 'ios') return setActions(choices);
    const destructive = choices.findIndex(([, , danger]) => danger);
    ActionSheetIOS.showActionSheetWithOptions({
      options: [...choices.map(([label]) => label), 'Cancel'],
      cancelButtonIndex: choices.length,
      destructiveButtonIndex: destructive < 0 ? undefined : destructive,
      userInterfaceStyle: 'dark',
    }, (index) => choices[index]?.[1]());
  }

  const close = () => setActions([]);
  const sheet = actions.length ? (
    <Modal transparent visible onRequestClose={close} animationType="fade">
      <View style={styles.backdrop}>
        <Pressable accessibilityLabel="Close menu" style={StyleSheet.absoluteFill} onPress={close} />
        <ScrollView
          style={styles.sheet}
          contentContainerStyle={[styles.options, { paddingBottom: insets.bottom + 12 }]}
          keyboardShouldPersistTaps="handled"
        >
          {actions.map(([label, select, danger]) => (
            <Button
              key={label}
              label={label}
              tone={danger ? 'danger' : 'plain'}
              onPress={() => {
                close();
                select();
              }}
            />
          ))}
          <Button label="Cancel" tone="quiet" onPress={close} />
        </ScrollView>
      </View>
    </Modal>
  ) : null;
  return { show, sheet };
}

const styles = StyleSheet.create({
  backdrop: { flex: 1, justifyContent: 'flex-end', backgroundColor: '#0009' },
  sheet: { maxHeight: '80%', flexGrow: 0, borderTopLeftRadius: 24, borderTopRightRadius: 24, backgroundColor: colors.background },
  options: { gap: 8, padding: 16 },
});
