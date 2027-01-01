// The first page of a phone with no paired computer, with a way to a direct
// connection under it. That needs neither a pairing nor Globe Connect.

import { useNavigation } from '@react-navigation/native';
import type { NativeStackNavigationProp } from '@react-navigation/native-stack';
import type { ReactNode } from 'react';
import { StyleSheet, View } from 'react-native';
import { SafeAreaProvider, SafeAreaView } from 'react-native-safe-area-context';
import type { Routes } from '../screens/routes.ts';
import { Button } from '../ui/common.tsx';
import { colors } from '../ui/theme.ts';

export function FrontDoor({ children }: { children: ReactNode }) {
  const navigation = useNavigation<NativeStackNavigationProp<Routes>>();
  return (
    <View style={styles.screen}>
      {/* The page ends above the button, so it has no round corner of its own to avoid. */}
      <SafeAreaProvider style={styles.screen}>{children}</SafeAreaProvider>
      <SafeAreaView edges={['right', 'bottom', 'left']} style={styles.foot}>
        <Button
          label="Open a project by its link"
          tone="quiet"
          hint="Connects to one project over HTTPS, with its chats, terminal, files and automations"
          onPress={() => navigation.navigate('Direct')}
        />
      </SafeAreaView>
    </View>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  foot: { borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.line, padding: 6 },
});
