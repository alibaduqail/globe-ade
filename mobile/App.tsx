// Which screens there are. Everything they show comes from `client` in
// `src/ui/phone.ts`.

import { DarkTheme, NavigationContainer, StackActions, useNavigationContainerRef } from '@react-navigation/native';
import {
  createNativeStackNavigator,
  type NativeStackNavigationOptions,
} from '@react-navigation/native-stack';
import { useCallback, useEffect, useState } from 'react';
import { Alert, Linking } from 'react-native';
import { android } from './src/android.ts';
import { incomingTarget, type Incoming } from './src/android-watch.ts';
import { SafeAreaProvider } from 'react-native-safe-area-context';
import { DirectScreen } from './src/direct/Direct.tsx';
import { DirectThreadScreen } from './src/direct/DirectThread.tsx';
import { FrontDoor } from './src/direct/FrontDoor.tsx';
import { AccountScreen } from './src/screens/Account.tsx';
import { Requests } from './src/screens/Approve.tsx';
import { ChangeScreen, ChangesScreen } from './src/screens/Changes.tsx';
import { ChannelScreen } from './src/screens/Channel.tsx';
import { HomeScreen } from './src/screens/Home.tsx';
import { JoinScreen } from './src/screens/Join.tsx';
import { ModelScreen } from './src/screens/Model.tsx';
import { NewThreadScreen } from './src/screens/NewThread.tsx';
import { PairScreen } from './src/screens/Pair.tsx';
import { RenameScreen } from './src/screens/Rename.tsx';
import type { Routes } from './src/screens/routes.ts';
import { StartScreen } from './src/screens/Start.tsx';
import { ThreadScreen } from './src/screens/Thread.tsx';
import { UsernameScreen } from './src/screens/Username.tsx';
import { useClient, useReduceMotion } from './src/ui/phone.ts';
import { colors } from './src/ui/theme.ts';
import type { AlertPlace } from './src/alert-place.ts';
import { placeKey } from './src/boards.ts';
import { notifications } from './src/platform.ts';
import { alertRoute } from './src/present-connect.ts';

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

const sheet: NativeStackNavigationOptions = {
  headerShown: false,
  presentation: 'formSheet',
  sheetAllowedDetents: [0.72, 1],
  sheetGrabberVisible: true,
  contentStyle: { backgroundColor: colors.background },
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
  return [link, useCallback(() => setLink(null), [])] as const;
}

export default function App() {
  const state = useClient();
  const { host, connect, connection } = state;
  const paired = host !== null;
  /** Without Globe Connect, pairing is all there is, and the first page. */
  const pairFirst = !paired && connect.phase === 'unavailable';
  const navigation = useNavigationContainerRef<Routes>();
  const [link, used] = usePairingLink();
  const reduceMotion = useReduceMotion();
  // It may open the app, and then there is nothing to navigate yet.
  const [ready, setReady] = useState(false);
  const [incoming, receive] = useState<Incoming | null>(null);
  useEffect(() => {
    if (!android) return;
    const subscription = android.addListener('incoming', receive);
    const first = android.initial();
    if (first) receive(first);
    return () => subscription.remove();
  }, []);
  useEffect(() => {
    if (!ready || !incoming || !navigation.isReady()) return;
    const target = incomingTarget(state, incoming);
    if (target === 'wait') return;
    receive(null);
    if ('problem' in target) Alert.alert('Globe', target.problem);
    else if (target.page === 'NewThread') {
      navigation.dispatch(StackActions.push('NewThread', { sharedText: target.text }));
    } else {
      navigation.navigate('Thread', { id: target.id });
    }
  }, [ready, incoming, state, navigation]);
  // A phone that is still signing in may be about to hear that it was removed.
  const settled = ready && !(paired && connection.phase === 'connecting');
  // A project's own link has a token where a computer's has a code.
  const directLink = link?.includes('/pair#token=') ? link : null;
  const pairLink = directLink ? null : link;
  useEffect(() => {
    if (pairLink && settled && !pairFirst) navigation.navigate('Pair');
  }, [pairLink, settled, pairFirst, navigation]);
  useEffect(() => {
    if (directLink && ready) navigation.navigate('Direct', undefined, { pop: true });
  }, [directLink, ready, navigation]);
  // A tap on an alert opens its place, also while its computer isn't connected yet.
  const [tapped, setTapped] = useState<AlertPlace | null>(null);
  useEffect(() => notifications?.onAlertTap(setTapped), []);
  useEffect(() => {
    if (!tapped || !ready || !paired) return;
    const to = alertRoute(state, tapped);
    // Without a route, its computer was removed from this phone.
    if (to?.page === 'Thread') navigation.navigate('Thread', { id: to.id });
    else if (to) navigation.navigate('Channel', { space: to.space, task: to.task, post: to.post });
    setTapped(null);
  }, [tapped, ready, paired, state, navigation]);
  return (
    <SafeAreaProvider>
      <Requests>
        <NavigationContainer ref={navigation} theme={theme} onReady={() => setReady(true)}>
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
                <Stack.Screen name="Thread" component={ThreadScreen} getId={({ params }) => params.id} />
                <Stack.Screen
                  name="Channel"
                  component={ChannelScreen}
                  getId={({ params }) => placeKey(params.space, params.task)}
                />
                <Stack.Screen name="Username" component={UsernameScreen} options={{ title: '' }} />
                <Stack.Screen
                  name="Changes"
                  component={ChangesScreen}
                  options={{ title: 'Changes' }}
                />
                <Stack.Screen name="Change" component={ChangeScreen} options={{ title: '' }} />
                <Stack.Screen
                  name="NewThread"
                  component={NewThreadScreen}
                  options={{ title: 'New thread' }}
                />
                <Stack.Screen
                  name="Model"
                  component={ModelScreen}
                  options={{ title: 'Model and effort', ...sheet }}
                />
                <Stack.Screen
                  name="Rename"
                  component={RenameScreen}
                  options={{ title: 'Rename', ...sheet }}
                />
              </>
            ) : pairFirst ? null : (
              <Stack.Screen name="Start" options={{ headerShown: false }}>
                {(props) => (
                  <FrontDoor>
                    <StartScreen {...props} />
                  </FrontDoor>
                )}
              </Stack.Screen>
            )}
            {/* With the first computer, and without the last, these make way for the page below. */}
            <Stack.Group navigationKey={paired ? 'paired' : 'first'} screenOptions={{ title: '' }}>
              <Stack.Screen name="Pair" options={{ headerShown: !pairFirst }}>
                {(props) => {
                  const page = (
                    <PairScreen
                      link={pairLink}
                      onLinkUsed={used}
                      done={() => paired && props.navigation.popTo('Home')}
                    />
                  );
                  return pairFirst ? <FrontDoor>{page}</FrontDoor> : page;
                }}
              </Stack.Screen>
              <Stack.Screen name="Join" component={JoinScreen} />
              <Stack.Screen
                name="Account"
                component={AccountScreen}
                options={{ title: 'Globe Connect' }}
              />
            </Stack.Group>
            {/* Apart from the group above, because pairing a computer changes nothing here. */}
            <Stack.Screen name="Direct" options={{ title: 'Direct project' }}>
              {(props) => <DirectScreen {...props} link={directLink} onLinkUsed={used} />}
            </Stack.Screen>
            <Stack.Screen name="DirectThread" component={DirectThreadScreen} options={{ title: '' }} />
          </Stack.Navigator>
        </NavigationContainer>
      </Requests>
    </SafeAreaProvider>
  );
}
