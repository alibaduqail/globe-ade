// Signing in to Globe Connect: the name of this phone, the browser, and the
// code that another device shows too. Every step can be left.

import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useEffect, useState } from 'react';
import { ActivityIndicator, Alert, Linking, Text } from 'react-native';
import type { ConnectState } from '../client.ts';
import { visible } from '../present.ts';
import { joinText, joinTrouble } from '../present-connect.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Compare, NameField, PHONE_NAME, Page } from '../ui/Page.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';
import type { Routes } from './routes.ts';
import { AskUsername } from './Username.tsx';

type Joining = Extract<ConnectState, { phase: 'joining' }>;

export function JoinScreen({ navigation }: NativeStackScreenProps<Routes, 'Join'>) {
  const { connect, username } = useClient();
  const joined = connect.phase === 'joined' && username !== null;
  useEffect(() => {
    if (joined && navigation.isFocused() && navigation.canGoBack()) navigation.goBack();
  }, [joined, navigation]);
  const [name, setName] = useState(PHONE_NAME);
  if (connect.phase === 'joined' && !joined) return <AskUsername who={connect.who} />;
  if (connect.phase === 'joining') return <JoiningPage state={connect} />;
  // For the moment until this page is gone.
  if (joined) return <Page title="This phone is in">{null}</Page>;
  return <SignIn connect={connect} name={name} setName={setName} />;
}

const cantOpen = () =>
  Alert.alert('The browser didn’t open', 'Try again, or stop and pair with a code instead.');

function SignIn({
  connect,
  name,
  setName,
}: {
  connect: ConnectState;
  name: string;
  setName: (name: string) => void;
}) {
  const notice = 'notice' in connect ? connect.notice : null;

  function start() {
    client.connect.signIn(name);
    const now = client.getState().connect;
    if (now.phase === 'joining' && now.step === 'signing_in') {
      Linking.openURL(now.url).catch(cantOpen);
    }
  }

  return (
    <Page title={connect.phase === 'cut_off' ? 'Join again' : 'Sign in'}>
      {notice ? <Notice text={notice.message} tone="warning" /> : null}
      <Text style={type.body}>
        You sign in with GitHub or Apple in the browser. Use the same account on every device.
      </Text>
      <NameField text={name} write={setName} />
      <Button label="Continue in the browser" tone="primary" onPress={start} />
    </Page>
  );
}

export function JoiningPage({ state }: { state: Joining }) {
  const { username } = useClient();
  const { title, text } = joinText(state);
  const trouble = joinTrouble(state);
  const connected = state.connection.phase === 'connected';

  // A good moment, because next the person waits for another device.
  if ('who' in state && username === null) return <AskUsername who={state.who} />;

  function stop() {
    // Before a code was shown, no device can have approved this phone.
    if (state.step !== 'compare' && state.step !== 'confirmed') return client.connect.cancel();
    Alert.alert('Stop joining?', 'If you approved this phone on the other device, remove it there.', [
      { text: 'Go on', style: 'cancel' },
      { text: 'Stop', style: 'destructive', onPress: client.connect.cancel },
    ]);
  }

  function startAgain() {
    Alert.alert(
      'Start the account again?',
      'This cuts off every other device on it, servers too. Each one has to join again.',
      [
        { text: 'Cancel', style: 'cancel' },
        { text: 'Start again', style: 'destructive', onPress: client.connect.startAgain },
      ],
    );
  }

  return (
    <Page title={title}>
      {'who' in state ? (
        <Text style={type.small}>
          Signed in as {visible(state.who)}. If that isn’t you, stop here.
        </Text>
      ) : null}
      {trouble ? (
        <Notice text={trouble} tone="warning">
          <Button label="Try now" tone="quiet" onPress={client.connect.retry} />
        </Notice>
      ) : null}
      <Text style={type.body}>{text}</Text>
      {state.step === 'signing_in' && !state.signedIn ? (
        <Button
          label="Open the browser again"
          tone="primary"
          onPress={() => void Linking.openURL(state.url).catch(cantOpen)}
        />
      ) : null}
      {state.step === 'compare' ? (
        <>
          <Compare
            // Another device may answer meanwhile, with a code of its own.
            key={`${state.round} ${state.by}`}
            code={state.code}
            same={{ label: 'It is the same', press: () => client.connect.confirm(state.round) }}
            different={{ label: 'It is different', press: client.connect.differ }}
          />
          <Text style={type.small}>
            If it is different, somebody else may be trying to get between your devices.
          </Text>
        </>
      ) : null}
      {(state.step === 'waiting' && state.approvers.length > 0) ||
      state.step === 'confirmed' ||
      (state.step === 'signing_in' && state.signedIn) ? (
        <ActivityIndicator color={colors.muted} />
      ) : null}
      {state.step === 'waiting' ? (
        <Button
          label={
            state.approvers.length > 0 ? 'I have none of these any more' : 'Start the account again'
          }
          tone={state.approvers.length > 0 ? 'quiet' : 'primary'}
          disabled={!connected}
          hint="Asks before it cuts off your other devices"
          onPress={startAgain}
        />
      ) : null}
      <Button label="Stop" tone="quiet" onPress={stop} />
    </Page>
  );
}
