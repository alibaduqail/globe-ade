// What there is before there is a computer: signing in or pairing with a code,
// and, once signed in, how a computer gets here.

import { useIsFocused } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { Text } from 'react-native';
import { nextStep, visible } from '../present.ts';
import { accountTrouble } from '../present-connect.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Page } from '../ui/Page.tsx';
import { client, useClient } from '../ui/phone.ts';
import { type } from '../ui/theme.ts';
import { AccountBody } from './Account.tsx';
import { JoiningPage } from './Join.tsx';
import type { Routes } from './routes.ts';
import { AskUsername } from './Username.tsx';

export function StartScreen({ navigation }: NativeStackScreenProps<Routes, 'Start'>) {
  const { connect, connection, username } = useClient();
  const focused = useIsFocused();
  // What ended the last pairing, such as a removal on the computer.
  const ended = connection.phase === 'refused' ? connection.refusal : null;
  const pair = (
    <Button label="Pair with a code instead" onPress={() => navigation.navigate('Pair')} />
  );
  const last = ended ? (
    <Notice text={`${ended.message} ${nextStep(ended)}`.trim()} tone="warning" />
  ) : null;

  // The app was closed while the person was in the browser.
  if (connect.phase === 'joining') {
    return focused ? <JoiningPage state={connect} /> : <Page title="Sign in">{null}</Page>;
  }

  if (connect.phase === 'joined') {
    // The Join page may be on top and asks the same.
    if (username === null && focused) return <AskUsername who={connect.who} />;
    const trouble = accountTrouble(connect);
    return (
      <Page title="Now add a computer">
        {last}
        {trouble ? (
          <Notice text={trouble} tone="warning">
            <Button label="Try now" tone="quiet" onPress={client.connect.retry} />
          </Notice>
        ) : null}
        <Text style={type.body}>
          Open Globe on your computer and sign in to Globe Connect in its settings, with the same
          account. Then this phone asks whether to let it in.
        </Text>
        <Text style={type.small}>
          You are signed in as {visible(connect.who)}. Keep Globe open here meanwhile.
        </Text>
        <Button label="Account and devices" onPress={() => navigation.navigate('Account')} />
        {pair}
      </Page>
    );
  }

  if (connect.phase === 'cut_off' || connect.phase === 'update_needed') {
    return (
      <Page title="Globe Connect">
        {last}
        <AccountBody connect={connect} navigation={navigation} />
        {pair}
      </Page>
    );
  }

  const notice = connect.phase === 'signed_out' ? connect.notice : null;
  return (
    <Page title="Your computers, on this phone">
      {last}
      {notice ? <Notice text={notice.message} tone="warning" /> : null}
      <Text style={type.body}>
        Sign in once, and every computer you own shows up here by itself, with all its threads.
      </Text>
      <Button label="Sign in" tone="primary" onPress={() => navigation.navigate('Join')} />
      <Text style={type.small}>
        Or pair with one computer by the code it shows. That needs Tailscale on both.
      </Text>
      {pair}
    </Page>
  );
}
