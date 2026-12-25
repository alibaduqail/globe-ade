// First start: scan the code or type it, see whose computer answered, then pair.

import { CameraView, useCameraPermissions } from 'expo-camera';
import { useEffect, useRef, useState } from 'react';
import {
  ActivityIndicator,
  KeyboardAvoidingView,
  Linking,
  Platform,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native';
import type { HostFound } from '../client.ts';
import type { Refusal } from '../connection.ts';
import { normalizeCode, parseAppLink, parseTypedAddress } from '../pairing-link.ts';
import { nextStep, visible } from '../present.ts';
import { Button, Notice } from '../ui/common.tsx';
import { PageArea } from '../ui/Page.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, mono, type } from '../ui/theme.ts';

const WARNING = 'A paired phone can read your threads and approve commands on that computer.';

type Step =
  | { name: 'form' }
  | { name: 'scan' }
  | { name: 'wait'; text: string }
  | { name: 'confirm'; url: string; code: string; host: HostFound };

export function PairScreen({
  link,
  onLinkUsed,
  done,
}: {
  link: string | null;
  onLinkUsed: () => void;
  /** It is paired. The first computer moves the app on by itself. */
  done: () => void;
}) {
  const state = useClient();
  const [step, setStep] = useState<Step>({ name: 'form' });
  const [address, setAddress] = useState('');
  const [code, setCode] = useState('');
  const [phone, setPhone] = useState(Platform.OS === 'ios' ? 'iPhone' : 'Android phone');
  const [problem, setProblem] = useState<string | null>(null);
  const [refusal, setRefusal] = useState<Refusal | null>(null);
  /** Only the latest attempt may move the screen on. */
  const attempt = useRef(0);

  // What ended the last pairing, such as a removal on the computer.
  const shown =
    refusal ??
    // Of another computer, it is not for here.
    (!state.host && state.connection.phase === 'refused' ? state.connection.refusal : null);

  function start() {
    setProblem(null);
    setRefusal(null);
    return ++attempt.current;
  }

  async function look(url: string, code: string) {
    const mine = start();
    setStep({ name: 'wait', text: 'Looking for your computer…' });
    const found = await client.readHost(url);
    if (mine !== attempt.current) return;
    if ('refusal' in found) {
      setRefusal(found.refusal);
      setStep({ name: 'form' });
    } else {
      setStep({ name: 'confirm', url, code, host: found.host });
    }
  }

  function open(link: string) {
    const parsed = parseAppLink(link, __DEV__);
    if (parsed) return void look(parsed.url, parsed.code);
    start();
    setProblem('That isn’t a Globe pairing code.');
    setStep({ name: 'form' });
  }

  useEffect(() => {
    if (!link) return;
    onLinkUsed();
    open(link);
  }, [link]);

  function submitTyped() {
    // A whole link may be pasted into the address field.
    const pasted = parseAppLink(address.trim(), __DEV__);
    if (pasted) return void look(pasted.url, pasted.code);
    const url = parseTypedAddress(address, __DEV__);
    const typed = normalizeCode(code);
    start();
    if (!url) {
      return setProblem('Type the address your computer shows. It ends in .ts.net.');
    }
    if (!typed) return setProblem('The code has 12 letters and digits.');
    void look(url, typed);
  }

  async function pair(target: Extract<Step, { name: 'confirm' }>) {
    const mine = start();
    setStep({ name: 'wait', text: `Pairing with ${visible(target.host.name)}…` });
    const refused = await client.pair({ ...target, name: phone });
    if (mine !== attempt.current) return;
    if (!refused) return done();
    setRefusal(refused);
    setStep({ name: 'form' });
  }

  if (step.name === 'scan') {
    return <Scanner found={open} cancel={() => setStep({ name: 'form' })} />;
  }

  return (
    <PageArea>
      <KeyboardAvoidingView behavior="padding" style={styles.screen}>
        <ScrollView contentContainerStyle={styles.body} keyboardShouldPersistTaps="handled">
          <Text accessibilityRole="header" maxFontSizeMultiplier={1.6} style={styles.title}>
            {step.name === 'confirm' ? 'Is this your computer?' : 'Pair with your computer'}
          </Text>

          {step.name === 'wait' ? (
            <View style={styles.wait}>
              <ActivityIndicator color={colors.text} />
              <Text style={type.body}>{step.text}</Text>
              <Button
                label="Cancel"
                tone="quiet"
                onPress={() => {
                  start();
                  if (client.cancelPairing()) {
                    setProblem(
                      'Your computer may already list this phone. If it does, remove it there.',
                    );
                  }
                  setStep({ name: 'form' });
                }}
              />
            </View>
          ) : null}

          {step.name === 'confirm' ? (
            <>
              <View style={styles.card}>
                <Text style={type.title}>{visible(step.host.name)}</Text>
                <Text style={type.small}>{step.url.replace(/^wss?:\/\/|\/ws$/g, '')}</Text>
              </View>
              <Notice text={WARNING} tone="warning" />
              <Text style={type.small}>This phone’s name on the computer</Text>
              <TextInput
                accessibilityLabel="This phone’s name on the computer"
                value={phone}
                onChangeText={setPhone}
                maxLength={64}
                keyboardAppearance="dark"
                style={styles.input}
              />
              <Button label="Pair" tone="primary" onPress={() => void pair(step)} />
              <Button label="Cancel" tone="quiet" onPress={() => setStep({ name: 'form' })} />
            </>
          ) : null}

          {step.name === 'form' ? (
            <>
              {shown ? (
                <Notice text={`${shown.message} ${nextStep(shown)}`.trim()} tone="warning" />
              ) : null}
              <Text style={type.body}>
                On your computer, open Globe’s settings and turn on Phone access. Then scan the code
                it shows.
              </Text>
              <Text style={type.small}>{WARNING}</Text>
              <Button label="Scan QR code" tone="primary" onPress={() => setStep({ name: 'scan' })} />
              <Text accessibilityRole="header" style={[type.title, styles.or]}>
                Or type it
              </Text>
              <TextInput
                accessibilityLabel="Computer address"
                placeholder="computer.tailnet.ts.net"
                placeholderTextColor={colors.muted}
                value={address}
                onChangeText={setAddress}
                autoCapitalize="none"
                autoCorrect={false}
                keyboardType="url"
                keyboardAppearance="dark"
                style={styles.input}
              />
              <TextInput
                accessibilityLabel="Pairing code"
                placeholder="12-character code"
                placeholderTextColor={colors.muted}
                value={code}
                onChangeText={setCode}
                autoCapitalize="characters"
                autoCorrect={false}
                keyboardAppearance="dark"
                returnKeyType="go"
                onSubmitEditing={submitTyped}
                style={[styles.input, styles.code]}
              />
              {problem ? <Notice text={problem} tone="warning" /> : null}
              <Button label="Continue" onPress={submitTyped} disabled={!address.trim()} />
            </>
          ) : null}
        </ScrollView>
      </KeyboardAvoidingView>
    </PageArea>
  );
}

function Scanner({ found, cancel }: { found: (data: string) => void; cancel: () => void }) {
  const [permission, request] = useCameraPermissions();
  const done = useRef(false);
  useEffect(() => {
    if (permission && !permission.granted && permission.canAskAgain) void request();
  }, [permission]);
  return (
    <PageArea>
      <Text
        accessibilityRole="header"
        maxFontSizeMultiplier={1.6}
        style={[styles.title, styles.scanTitle]}
      >
        Scan the code on your computer
      </Text>
      <View style={styles.camera}>
        {permission?.granted ? (
          <CameraView
            style={StyleSheet.absoluteFill}
            barcodeScannerSettings={{ barcodeTypes: ['qr'] }}
            onBarcodeScanned={({ data }) => {
              // The camera reports the same code many times a second.
              if (done.current) return;
              done.current = true;
              found(data);
            }}
          />
        ) : (
          <View style={styles.wait}>
            <Text style={[type.body, styles.center]}>
              {permission?.canAskAgain === false
                ? 'Camera access is off for Globe. Turn it on in Settings, or type the code.'
                : 'Globe needs the camera to scan the code.'}
            </Text>
            {permission?.canAskAgain === false ? (
              <Button label="Open Settings" onPress={() => void Linking.openSettings()} />
            ) : null}
          </View>
        )}
      </View>
      <View style={styles.body}>
        <Button label="Type it instead" onPress={cancel} />
      </View>
    </PageArea>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 20, gap: 14 },
  title: { fontSize: 30, fontWeight: '800', letterSpacing: -0.6, color: colors.text, marginBottom: 4 },
  scanTitle: { paddingHorizontal: 20, paddingTop: 12 },
  or: { marginTop: 16 },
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
  code: { fontFamily: mono, letterSpacing: 1 },
  card: { padding: 16, borderRadius: 20, backgroundColor: colors.raised, gap: 4 },
  wait: { flex: 1, alignItems: 'center', justifyContent: 'center', padding: 20, gap: 14 },
  center: { textAlign: 'center' },
  camera: { flex: 1, margin: 20, borderRadius: 26, overflow: 'hidden', backgroundColor: '#000' },
});
