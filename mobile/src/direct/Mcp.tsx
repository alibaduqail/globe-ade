// Tools with an interface of their own, from the project's MCP servers, over a
// direct connection. Each call is shown in full and approved before it is sent.

import * as Clipboard from 'expo-clipboard';
import { randomUUID } from 'expo-crypto';
import { useEffect, useReducer, useRef, useState } from 'react';
import { AccessibilityInfo, ActivityIndicator, ScrollView, StyleSheet, Text, TextInput, View } from 'react-native';
import { WebView } from 'react-native-webview';
import { visible } from '../present.ts';
import { Button, Notice } from '../ui/common.tsx';
import { colors, mono, type } from '../ui/theme.ts';
import type { DirectContext } from './context.ts';
import { appDocument, delivery, INNER_FRAMES, mayLoad } from './mcp/document.ts';
import { ARM_DELAY, describe, MAX_ARGUMENTS, McpApps, shown, type App, type Frame, type Pending } from './mcp/model.ts';

// The names that the MCP Apps protocol gives to a host's colors.
const LOOK = {
  theme: 'dark' as const,
  variables: {
    '--color-background-primary': colors.background,
    '--color-background-secondary': colors.raised,
    '--color-background-tertiary': colors.chosen,
    '--color-text-primary': colors.text,
    '--color-text-secondary': colors.muted,
    '--color-text-danger': colors.danger,
    '--color-text-warning': colors.warning,
    '--color-text-success': colors.ok,
    '--color-border-primary': colors.line,
    '--color-ring-primary': colors.link,
  },
};

export default function Mcp({ context }: { context: DirectContext }) {
  const [model, setModel] = useState<McpApps | null>(null);
  const [, draw] = useReducer((count: number) => count + 1, 0);
  const page = useRef<{ frame: Frame; view: WebView<object> } | null>(null);
  useEffect(() => {
    const made = new McpApps(context, {
      newSecret: randomUUID,
      changed: draw,
      post: (frame, message) => {
        if (page.current?.frame === frame) page.current.view.injectJavaScript(delivery(message));
      },
      look: LOOK,
    });
    setModel(made);
    void made.start();
    return () => made.close();
  }, [context]);

  if (!model) return null;
  if (!model.allowed) return <Notice text="MCP apps aren’t available to this session." />;
  const { pending, frame } = model;
  return (
    <View style={styles.screen}>
      {/* The app stays loaded behind a question, and out of reach. */}
      <View
        accessibilityElementsHidden={!!pending}
        importantForAccessibility={pending ? 'no-hide-descendants' : 'auto'}
        pointerEvents={pending ? 'none' : 'auto'}
        style={styles.screen}
      >
        <ScrollView
          automaticallyAdjustKeyboardInsets
          keyboardShouldPersistTaps="handled"
          style={styles.screen}
          contentContainerStyle={styles.body}
        >
          {model.message ? <Notice text={model.message} /> : null}
          {model.busy ? (
            <View accessibilityLiveRegion="polite" style={styles.row}>
              <ActivityIndicator color={colors.muted} />
              <Text style={type.small}>{model.busy}</Text>
            </View>
          ) : null}
          {frame ? (
            <View style={styles.group}>
              <Heading text={visible(frame.app.title)} />
              <Text style={type.small}>
                {`This app comes from ${visible(model.server?.name ?? '')}. Don’t enter passwords or keys in it.`}
              </Text>
              <Button label="Close app" onPress={() => model.closeApp('App closed.')} />
              {model.suggestion === null ? null : <Suggestion model={model} text={model.suggestion} />}
              {frame.ready ? null : <Text style={type.small}>Waiting for the app to start…</Text>}
              <AppPage
                key={frame.secret}
                model={model}
                frame={frame}
                attach={(view) => {
                  if (view) page.current = { frame, view };
                  else if (page.current?.frame === frame) page.current = null;
                }}
              />
            </View>
          ) : model.app ? (
            <Call model={model} app={model.app} />
          ) : (
            <Choose model={model} />
          )}
          {model.result ? (
            <View style={styles.group}>
              <Heading text="Result" />
              <Text selectable style={[type.code, styles.block]}>
                {describe(model.result)}
              </Text>
            </View>
          ) : null}
        </ScrollView>
      </View>
      {pending ? <Review model={model} pending={pending} /> : null}
    </View>
  );
}

function Choose({ model }: { model: McpApps }) {
  const { servers, server, apps } = model;
  const busy = !!model.busy;
  return (
    <>
      <View style={styles.group}>
        <Heading text="Servers" />
        {servers?.length === 0 ? (
          <Text style={type.small}>
            No server can be used here. Globe needs an enabled HTTP MCP server for this project, with no stored
            credentials or extra headers.
          </Text>
        ) : null}
        {!servers && !busy ? <Button label="Try again" onPress={() => void model.start()} /> : null}
        {servers?.map((one) => (
          <View key={one.name} style={styles.card}>
            <Text style={type.label}>{visible(one.name)}</Text>
            <Text style={type.small}>{visible(one.origin)}</Text>
            {one === server ? (
              <Button
                label={apps ? 'Load tools again' : 'Connect and load tools'}
                tone="primary"
                disabled={busy}
                onPress={() => void model.load()}
              />
            ) : (
              <Button
                label={`Choose ${visible(one.name)}`}
                hint="Doesn’t contact the server"
                disabled={busy}
                onPress={() => model.choose(one)}
              />
            )}
          </View>
        ))}
      </View>
      {apps ? (
        <View style={styles.group}>
          <Heading text="Tools with an app" />
          {apps.length ? null : <Text style={type.small}>This server has no tools with an app.</Text>}
          {apps.map((app) => (
            <View key={app.itemId} style={styles.card}>
              <Text style={type.label}>{visible(app.title)}</Text>
              <Text style={type.small}>{`${visible(app.name)} · ${effect(app)}`}</Text>
              <Button label={`Open ${visible(app.title)}`} disabled={busy} onPress={() => model.pick(app)} />
            </View>
          ))}
        </View>
      ) : null}
    </>
  );
}

function Call({ model, app }: { model: McpApps; app: App }) {
  const busy = !!model.busy;
  return (
    <View style={styles.group}>
      <Button label="Back to tools" tone="quiet" disabled={busy} onPress={() => model.pick(null)} />
      <Heading text={visible(app.title)} />
      <Text style={type.small}>{`${visible(app.name)} · ${effect(app)}`}</Text>
      <TextInput
        accessibilityLabel="Arguments as a JSON object"
        multiline
        editable={!busy}
        maxLength={MAX_ARGUMENTS}
        value={model.text}
        onChangeText={(text) => model.edit(text)}
        autoCapitalize="none"
        autoCorrect={false}
        smartInsertDelete={false}
        spellCheck={false}
        keyboardAppearance="dark"
        selectionColor={colors.link}
        style={styles.input}
      />
      <Button label="Review call" tone="primary" disabled={busy} onPress={() => model.review()} />
      <Text style={type.small}>Expected arguments</Text>
      <Text selectable style={[type.code, styles.block]}>
        {shown(JSON.stringify(app.inputSchema, null, 2))}
      </Text>
    </View>
  );
}

function Review({ model, pending }: { model: McpApps; pending: Pending }) {
  const { app, server, fromApp, text } = pending;
  const [armed, setArmed] = useState(!fromApp);
  const title = `${fromApp ? 'The app asks to run' : 'Run'} ${visible(app.title)}?`;
  useEffect(() => {
    AccessibilityInfo.announceForAccessibility(title);
    setArmed(!fromApp);
    if (!fromApp) return;
    const timer = setTimeout(() => setArmed(true), ARM_DELAY + 50);
    return () => clearTimeout(timer);
  }, [pending, fromApp, title]);
  return (
    <View accessibilityViewIsModal style={styles.review}>
      <ScrollView style={styles.screen} contentContainerStyle={styles.body}>
        <Heading text={title} />
        <Text style={type.body}>{`Server: ${visible(server.name)}`}</Text>
        <Text style={type.body}>{`Address: ${visible(server.origin)}`}</Text>
        <Text style={type.body}>{`Tool: ${visible(app.name)}`}</Text>
        <Text style={type.small}>{effect(app)}</Text>
        <Text style={type.small}>Exact arguments</Text>
        <Text selectable style={[type.code, styles.block]}>
          {text}
        </Text>
      </ScrollView>
      <View style={styles.answers}>
        <Button label="Don’t run" style={styles.answer} onPress={() => model.cancel(pending)} />
        <Button
          label="Run tool"
          tone="primary"
          disabled={!armed}
          style={styles.answer}
          onPress={() => void model.confirm(pending)}
        />
      </View>
    </View>
  );
}

function Suggestion({ model, text }: { model: McpApps; text: string }) {
  return (
    <View style={styles.card}>
      <Text style={type.label}>The app suggests this message. It wasn’t sent.</Text>
      <Text selectable style={type.body}>
        {text}
      </Text>
      <Button
        label="Copy text"
        onPress={() => {
          void Clipboard.setStringAsync(text).then(() => AccessibilityInfo.announceForAccessibility('Text copied'));
        }}
      />
      <Button label="Dismiss" tone="quiet" onPress={() => model.dismissSuggestion()} />
    </View>
  );
}

function AppPage({
  model,
  frame,
  attach,
}: {
  model: McpApps;
  frame: Frame;
  attach: (view: WebView<object> | null) => void;
}) {
  const [source] = useState(() => ({ html: appDocument(frame.html, frame.secret), baseUrl: 'about:blank' }));
  const crashed = () => model.stop(frame, 'The app stopped working, so Globe closed it.');
  return (
    <View style={{ height: frame.height }}>
      <WebView<object>
        ref={attach}
        accessibilityLabel={`App for ${visible(frame.app.title)}`}
        source={source}
        style={styles.page}
        // The library opens an address outside this list in the browser. So all
        // of them are on it, and the next line refuses every one but this page.
        originWhitelist={['*']}
        onShouldStartLoadWithRequest={({ url }) => mayLoad(url)}
        onMessage={(event) => model.receive(frame, event.nativeEvent.data)}
        onError={crashed}
        onContentProcessDidTerminate={crashed}
        onRenderProcessGone={crashed}
        injectedJavaScriptBeforeContentLoaded={INNER_FRAMES}
        injectedJavaScriptBeforeContentLoadedForMainFrameOnly={false}
        // Nothing is kept, and nothing of the phone is within reach.
        incognito
        cacheEnabled={false}
        domStorageEnabled={false}
        sharedCookiesEnabled={false}
        thirdPartyCookiesEnabled={false}
        saveFormDataDisabled
        allowFileAccess={false}
        allowFileAccessFromFileURLs={false}
        allowUniversalAccessFromFileURLs={false}
        geolocationEnabled={false}
        mediaCapturePermissionGrantType="deny"
        mixedContentMode="never"
        javaScriptCanOpenWindowsAutomatically={false}
        setSupportMultipleWindows={false}
        allowsLinkPreview={false}
        dataDetectorTypes="none"
        allowsBackForwardNavigationGestures={false}
        webviewDebuggingEnabled={false}
        nestedScrollEnabled
      />
    </View>
  );
}

/** What the server says about the tool. Globe has no way to check it. */
const effect = ({ readOnly }: App) =>
  readOnly ? 'The server says that this only reads.' : 'This may change data.';

const Heading = ({ text }: { text: string }) => (
  <Text accessibilityRole="header" style={type.title}>
    {text}
  </Text>
);

const styles = StyleSheet.create({
  screen: { flex: 1, backgroundColor: colors.background },
  body: { padding: 16, gap: 20 },
  group: { gap: 10 },
  row: { flexDirection: 'row', alignItems: 'center', gap: 8 },
  card: { backgroundColor: colors.raised, borderRadius: 14, padding: 12, gap: 6 },
  block: { backgroundColor: colors.code, borderRadius: 14, padding: 12 },
  page: { flex: 1, backgroundColor: 'transparent' },
  input: {
    minHeight: 120,
    borderRadius: 14,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    paddingHorizontal: 14,
    paddingVertical: 10,
    fontSize: 16,
    fontFamily: mono,
    color: colors.text,
    backgroundColor: colors.raised,
    textAlignVertical: 'top',
  },
  review: { position: 'absolute', top: 0, right: 0, bottom: 0, left: 0, backgroundColor: colors.background },
  answers: { flexDirection: 'row', gap: 10, padding: 16 },
  answer: { flex: 1 },
});
