// Other devices that ask to join. A request shows as a small bar wherever the
// person is, takes neither the screen nor the keyboard, and opens on a tap. Only
// that tap makes a code. All of it is outside the navigator, so that a code
// stays up while the screens behind it change.

import { createContext, useContext, useEffect, useState, type ReactNode } from 'react';
import { AccessibilityInfo, ActivityIndicator, Modal, StyleSheet, Text, View } from 'react-native';
import { SafeAreaProvider, useSafeAreaInsets } from 'react-native-safe-area-context';
import type { ConnectState, RequestRow } from '../client.ts';
import type { Refusal } from '../connection.ts';
import { visible } from '../present.ts';
import { ICONS, accountTrouble, powers, removal, requestText } from '../present-connect.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Compare, Page, Row, Section } from '../ui/Page.tsx';
import { client, useClient, useReduceMotion } from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';

const Show = createContext<(request: RequestRow) => void>(() => {});

const requestsOf = (connect: ConnectState) => (connect.phase === 'joined' ? connect.requests : []);

/** Around the navigator. */
export function Requests({ children }: { children: ReactNode }) {
  const { connect } = useClient();
  const reduceMotion = useReduceMotion();
  /** A device keeps its id when it asks again, and its request does not. */
  const [device, setDevice] = useState<string | null>(null);
  const [later, setLater] = useState<ReadonlySet<string>>(new Set());
  const requests = requestsOf(connect);
  const request = requests.find((one) => one.device === device);
  const next =
    requests.find((one) => one.approved && !one.code) ??
    requests.find((one) => !one.approved && !later.has(one.device));

  function show({ id, device }: RequestRow) {
    client.connect.openRequest(id);
    setDevice(device);
  }
  function hide({ id, device, approved }: RequestRow) {
    if (approved) client.connect.closeRequest(id);
    else setLater((old) => new Set(old).add(device));
  }
  function close() {
    if (request) client.connect.closeRequest(request.id);
    // They have seen it. It is in Settings for as long as the device asks.
    if (device) setLater((old) => new Set(old).add(device));
    setDevice(null);
  }

  return (
    <Show.Provider value={show}>
      {children}
      {next && !device ? (
        <Bar key={next.device} request={next} look={() => show(next)} later={() => hide(next)} />
      ) : null}
      <Modal
        visible={device !== null}
        animationType={reduceMotion ? 'none' : 'slide'}
        presentationStyle="pageSheet"
        onRequestClose={close}
      >
        <SafeAreaProvider style={styles.sheet}>
          {request ? (
            <RequestPage key={request.device} request={request} connect={connect} close={close} />
          ) : (
            <Page title="It isn’t asking any more">
              <Text style={type.body}>
                The device stopped, or lost its connection. It can ask again.
              </Text>
              <Button label="Close" onPress={close} />
            </Page>
          )}
        </SafeAreaProvider>
      </Modal>
    </Show.Provider>
  );
}

function Bar({
  request,
  look,
  later,
}: {
  request: RequestRow;
  look: () => void;
  later: () => void;
}) {
  const insets = useSafeAreaInsets();
  const { approved } = request;
  const text = approved
    ? requestText(request).text
    : `${visible(request.name)} wants to join your devices.`;
  useEffect(() => AccessibilityInfo.announceForAccessibility(text), [text]);
  return (
    // Under the header, so that the way back stays free.
    <View pointerEvents="box-none" style={[styles.bar, { top: insets.top + 52 }]}>
      <View style={styles.card}>
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.label}>
          {text}
        </Text>
        <View style={styles.buttons}>
          <Button label={approved ? 'OK' : 'Not now'} tone="quiet" onPress={later} />
          {approved ? null : <Button label="Look" tone="primary" onPress={look} />}
        </View>
      </View>
    </View>
  );
}

/** The same requests as rows, for Settings. */
export function RequestSection() {
  const requests = requestsOf(useClient().connect).filter((one) => !one.approved);
  const show = useContext(Show);
  if (requests.length === 0) return null;
  return (
    <Section title="Asking to join">
      {requests.map((request, at) => (
        <Row
          key={request.device}
          first={at === 0}
          more
          icon={ICONS[request.kind]}
          label={visible(request.name)}
          hint="Shows the code to compare"
          press={() => show(request)}
        />
      ))}
    </Section>
  );
}

function RequestPage({
  request,
  connect,
  close,
}: {
  request: RequestRow;
  connect: ConnectState;
  close: () => void;
}) {
  const { id, kind, code, opened, approved } = request;
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<Refusal | null>(null);
  const { title, text } = requestText(request);
  const trouble = accountTrouble(connect);

  /** Shows why it did not work, or says that it did. */
  async function wait(what: Promise<Refusal | null>): Promise<boolean> {
    setBusy(true);
    setRefused(null);
    const refusal = await what;
    setBusy(false);
    setRefused(refusal);
    return refusal === null;
  }

  async function takeBack() {
    const { devices, entries } =
      connect.phase === 'joined' ? connect : { devices: [], entries: 0 };
    const listed = devices.find((one) => one.id === request.device);
    // Whoever it is may have let others in by now.
    const also = listed ? removal(listed, devices, false).also : [];
    if (!listed || (await wait(client.connect.remove(listed.id, also, entries)))) close();
  }

  function refuse() {
    client.connect.refuse(id);
    close();
  }

  return (
    <Page title={title}>
      {approved ? null : <Notice text={powers(kind)} tone="warning" />}
      {trouble ? <Notice text={trouble} tone="warning" /> : null}
      {refused ? <Notice text={refused.message} tone="warning" /> : null}
      {busy ? <ActivityIndicator color={colors.muted} /> : null}
      <Text style={type.body}>{text}</Text>
      {code ? (
        <Compare
          key={`${code} ${approved}`}
          code={code}
          disabled={busy}
          same={
            approved
              ? { label: 'Done', press: close }
              : {
                  label: 'It is the same: approve',
                  press: () => void wait(client.connect.approve(id)),
                }
          }
          different={
            approved
              ? { label: 'It was different: remove it', press: () => void takeBack() }
              : { label: 'It is different: refuse', press: refuse }
          }
        />
      ) : approved ? (
        <Button label="Done" tone="primary" onPress={close} />
      ) : (
        <>
          {opened ? (
            <ActivityIndicator color={colors.muted} />
          ) : (
            <Button
              label="Show a new code"
              tone="primary"
              disabled={trouble !== null}
              onPress={() => client.connect.openRequest(id)}
            />
          )}
          <Button label="Refuse" tone="danger" disabled={trouble !== null} onPress={refuse} />
        </>
      )}
      {approved ? null : <Button label="Not now" tone="quiet" disabled={busy} onPress={close} />}
      {code && !approved ? (
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>
          Approve only a device that is in front of you or that you just set up.
        </Text>
      ) : null}
    </Page>
  );
}

const styles = StyleSheet.create({
  sheet: { backgroundColor: colors.background },
  bar: { position: 'absolute', left: 12, right: 12 },
  card: {
    gap: 6,
    padding: 14,
    borderRadius: 20,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff2e',
    backgroundColor: colors.floating,
  },
  buttons: { flexDirection: 'row', flexWrap: 'wrap', justifyContent: 'flex-end', gap: 8 },
});
