// Which screens there are. Everything they show comes from `client` in
// `src/ui/phone.ts`.

import { DarkTheme, NavigationContainer } from '@react-navigation/native';
import { createNativeStackNavigator } from '@react-navigation/native-stack';
import { useCallback, useEffect, useState } from 'react';
import { Alert, Linking } from 'react-native';
import { SafeAreaProvider } from 'react-native-safe-area-context';
import { HomeScreen } from './src/screens/Home.tsx';
import { dropDrafts } from './src/githubDrafts.ts';
import { clearGitHub } from './src/ui/Accounts.tsx';
import { ModelScreen } from './src/screens/Model.tsx';
import { NewThreadScreen } from './src/screens/NewThread.tsx';
import { PairScreen } from './src/screens/Pair.tsx';
import type { Routes } from './src/screens/routes.ts';
import { ThreadScreen } from './src/screens/Thread.tsx';
import { useClient, useReduceMotion } from './src/ui/phone.ts';
import { colors } from './src/ui/theme.ts';

const Stack = createNativeStackNavigator<Routes>();

const theme = {
  ...DarkTheme,
  colors: {
    ...DarkTheme.colors,
    background: colors.background,
    card: colors.background,
    text: colors.text,
    primary: colors.tint,
    border: colors.line,
  },
};

/** A pairing link that opened the app, until the pairing screen takes it. */
function usePairingLink() {
  const [link, setLink] = useState<string | null>(null);
  useEffect(() => {
    const open = (url: string | null | undefined) => {
      // Other URLs open the app too, such as the one Expo Go starts it with.
      if (url?.includes('/pair')) setLink(url);
    };
    void Linking.getInitialURL().then(open);
    const listener = Linking.addEventListener('url', ({ url }) => open(url));
    return () => listener.remove();
  }, []);

  const { host, connection } = useClient();
  // A phone that is still signing in may be about to hear that it was removed.
  const signingIn = connection.phase === 'connecting';
  useEffect(() => {
    if (!link || !host || signingIn) return;
    setLink(null);
    Alert.alert('Already paired', `Unpair from ${host.name} in Settings first.`);
  }, [link, host, signingIn]);
  return [link, useCallback(() => setLink(null), [])] as const;
}

export default function App() {
  const paired = useClient().host !== null;
  useEffect(() => {
    if (paired) return;
    clearGitHub();
    dropDrafts();
  }, [paired]);
  const [link, used] = usePairingLink();
  const reduceMotion = useReduceMotion();
  return (
    <SafeAreaProvider>
      <NavigationContainer theme={theme}>
        <Stack.Navigator
          screenOptions={{
            animation: reduceMotion ? 'fade' : 'default',
            headerBackButtonDisplayMode: 'minimal',
            headerShadowVisible: false,
            headerTintColor: colors.text,
          }}
        >
          {paired ? (
            <>
              <Stack.Screen name="Home" component={HomeScreen} options={{ headerShown: false }} />
              <Stack.Screen name="Thread" component={ThreadScreen} />
              <Stack.Screen
                name="NewThread"
                component={NewThreadScreen}
                options={{ title: 'New thread' }}
              />
              <Stack.Screen
                name="Model"
                component={ModelScreen}
                options={{
                  title: 'Model and effort',
                  headerShown: false,
                  presentation: 'formSheet',
                  sheetAllowedDetents: [0.72, 1],
                  sheetGrabberVisible: true,
                  contentStyle: { backgroundColor: colors.background },
                }}
              />
            </>
          ) : (
            <Stack.Screen name="Pair" options={{ headerShown: false }}>
              {() => <PairScreen link={link} onLinkUsed={used} />}
            </Stack.Screen>
          )}
        </Stack.Navigator>
      </NavigationContainer>
    </SafeAreaProvider>
  );
}
