import { useIsFocused } from '@react-navigation/native';
import Database from 'expo-sqlite/kv-store';
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { Alert, Linking, StyleSheet, Switch, Text, TextInput, View } from 'react-native';
import { beginGitHub, pollGitHub, verificationPage } from '../githubLogin.ts';
import type { Result } from '../protocol.ts';
import { Button } from './common.tsx';
import { client, useAppActive, useClient } from './phone.ts';
import { colors, type } from './theme.ts';

const open = (page: string) =>
  void Linking.openURL(page).catch(() => Alert.alert('Couldn’t open the browser.'));
const devicePage = 'https://auth.openai.com/codex/device';

type Codex = Extract<Result, { kind: 'codex_account' }>;

const labels = {
  checking: 'Checking Codex…',
  chatgpt: 'Signed in with ChatGPT',
  api_key: 'Codex uses an API key. Signing in would change the computer’s account.',
  missing: 'Install Codex CLI on your paired computer to continue.',
  signed_out: 'Sign in to use your ChatGPT subscription with Codex.',
  waiting: 'Enter this code on OpenAI’s page. Only approve a login you started yourself.',
  busy: 'Another phone is signing in. Try again when it finishes.',
  failed:
    'Couldn’t verify sign-in. Check that Codex is up to date and device authorization is enabled in ChatGPT.',
};

export function AiSubscriptions() {
  const { connection } = useClient();
  const focused = useIsFocused();
  const active = useAppActive();
  const [account, setAccount] = useState<Codex>();
  type Action = 'status' | 'login' | 'cancel';
  const requested = useRef<Action>('status');
  const [attempt, retry] = useState(0);
  const supported = connection.phase === 'connected' && connection.codexAccount;
  const state = account?.state;
  const pending = state === 'checking' || state === 'waiting';
  function request(next: Action) {
    setAccount({ kind: 'codex_account', state: 'checking' });
    requested.current = next;
    retry((n) => n + 1);
  }

  useEffect(() => {
    if (!supported || !active || !focused) {
      requested.current = 'status';
      setAccount(undefined);
      return;
    }
    let stopped = false;
    let timer: ReturnType<typeof setTimeout>;
    async function read(op: 'status' | 'login' | 'cancel' | 'poll') {
      const reply = await client.codexAccount(op);
      if (stopped) return;
      if (reply.kind !== 'result' || reply.result.kind !== 'codex_account') {
        setAccount({ kind: 'codex_account', state: 'failed' });
        return;
      }
      const next = reply.result;
      setAccount(next);
      if (next.state === 'checking' || next.state === 'waiting') {
        timer = setTimeout(() => void read('poll'), next.state === 'checking' ? 600 : 2500);
      }
    }
    const action = requested.current;
    requested.current = 'status';
    void read(action);
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [supported, focused, active, attempt]);

  return (
    <>
      <Text accessibilityRole="header" style={styles.heading}>
        AI subscriptions
      </Text>
      <View style={styles.card}>
        <Text style={type.title}>OpenAI · Codex</Text>
        <Text accessibilityLiveRegion="polite" style={type.small}>
          {connection.phase !== 'connected'
            ? 'Connect to your paired computer to check your subscription.'
            : !supported
              ? 'Update Globe on your computer to enable phone sign-in.'
              : labels[state ?? 'checking']}
        </Text>
        {connection.phase !== 'connected' ? (
          <Button label="Reconnect to computer" onPress={client.retry} disabled={connection.phase === 'connecting'} />
        ) : null}
        {supported && state === 'waiting' && account?.code ? (
          <>
            <Text selectable style={styles.code}>
              {account.code}
            </Text>
            <Button label="Continue with ChatGPT" tone="primary" onPress={() => open(devicePage)} />
            <Button label="Cancel sign-in" onPress={() => request('cancel')} />
          </>
        ) : null}
        {supported && state === 'signed_out' ? (
          <>
            <Text style={type.small}>
              Approval signs Codex in on your paired computer for all spaces.
            </Text>
            <Button label="Sign in with ChatGPT" tone="primary" onPress={() => request('login')} />
          </>
        ) : null}
        {supported && !pending ? (
          <Button label="Refresh status" tone="quiet" onPress={() => request('status')} />
        ) : null}
        {supported && (state === 'failed' || state === 'missing') ? (
          <Button
            label="Codex sign-in help"
            onPress={() => open('https://developers.openai.com/codex/auth/')}
          />
        ) : null}
      </View>
    </>
  );
}

// Settings and GitHub share one sign-in. Only the public client ID survives a restart.
type Account = { login: string; token: string };
type Snapshot = { account?: Account; code?: string; busy?: boolean; error?: string };
let current: Snapshot = {};
let pending: AbortController | undefined;
const listeners = new Set<() => void>();
function subscribe(update: () => void) {
  listeners.add(update);
  return () => {
    listeners.delete(update);
  };
}
function publish(value: Snapshot) {
  current = value;
  listeners.forEach((fn) => fn());
}
function useSession() {
  return useSyncExternalStore(subscribe, () => current);
}
export function useGitHubAccount() {
  return useSession().account;
}
export function clearGitHub() {
  pending?.abort();
  pending = undefined;
  publish({});
}

const key = 'githubClientId';
function clientId() {
  try {
    return Database.getItemSync(key) ?? '';
  } catch {
    return '';
  }
}

async function authorize(client: string, privateRepos: boolean) {
  if (pending) return;
  pending = new AbortController();
  const { signal } = pending;
  publish({ busy: true });
  try {
    const flow = await beginGitHub({ client, signal }, privateRepos);
    if (signal.aborted) return;
    try {
      Database.setItemSync(key, client);
    } catch {
      /* Keep the current session usable. */
    }
    publish({ busy: true, code: flow.code });
    let seconds = flow.interval;
    while (!signal.aborted && Date.now() < flow.expires) {
      await new Promise<void>((resolve) => {
        const wake = () => {
          clearTimeout(timer);
          signal.removeEventListener('abort', wake);
          resolve();
        };
        const timer = setTimeout(wake, seconds * 1000);
        signal.addEventListener('abort', wake);
      });
      if (signal.aborted) return;
      if (Date.now() >= flow.expires) break;
      const result = await pollGitHub({ client, signal }, flow.device);
      if (signal.aborted) return;
      if (result === 'slow') seconds += 5;
      else if (result !== 'pending') {
        publish({ account: result });
        return;
      }
    }
    if (!signal.aborted) publish({ error: 'The GitHub code expired. Start again.' });
  } catch (error) {
    if (!signal.aborted)
      publish({ error: error instanceof Error ? error.message : 'Couldn’t reach GitHub.' });
  } finally {
    if (!signal.aborted) pending = undefined;
  }
}

export function GitHubAccount() {
  const { account, code, busy, error } = useSession();
  const [configure, setup] = useState(false);
  const [id, setId] = useState(clientId);
  const [privateRepos, enable] = useState(false);
  return (
    <>
      <Text accessibilityRole="header" style={styles.heading}>
        GitHub
      </Text>
      <View style={styles.card}>
        {account ? (
          <>
            <Text style={type.label}>Signed in as @{account.login}</Text>
            <Text style={type.small}>
              Signing out clears this phone’s session. To revoke access, open GitHub settings.
            </Text>
            <Button
              label="Manage GitHub access"
              tone="quiet"
              onPress={() => open('https://github.com/settings/applications')}
            />
            <Button label="Sign out of GitHub" tone="quiet" onPress={clearGitHub} />
          </>
        ) : busy ? (
          <>
            <Text style={type.small}>
              {code
                ? 'Enter this code on GitHub and approve access. Return here after approval.'
                : 'Requesting a GitHub code…'}
            </Text>
            {code ? (
              <>
                <Text selectable style={styles.code}>
                  {code}
                </Text>
                <Button
                  label="Continue on GitHub"
                  tone="primary"
                  onPress={() => open(verificationPage)}
                />
              </>
            ) : null}
            <Button label="Cancel sign-in" onPress={clearGitHub} />
          </>
        ) : (
          <>
            {configure ? (
              <>
                <Text style={type.small}>
                  Enter the public client ID for your GitHub OAuth app. Keep the client secret
                  private.
                </Text>
                <Text style={type.small}>
                  For a new app, use https://github.com for the homepage and
                  https://github.com/login/device for the callback. Check Enable Device Flow,
                  register, then copy Client ID.
                </Text>
                <Button
                  label="Register a GitHub OAuth app"
                  tone="quiet"
                  onPress={() => open('https://github.com/settings/applications/new')}
                />
                <TextInput
                  accessibilityLabel="GitHub client ID"
                  value={id}
                  onChangeText={setId}
                  style={[type.body, styles.field]}
                  autoCapitalize="none"
                  autoCorrect={false}
                  placeholder="Public client ID"
                  placeholderTextColor={colors.muted}
                />
                <View style={styles.row}>
                  <Text style={[type.body, { flex: 1 }]}>Include private repositories</Text>
                  <Switch
                    accessibilityLabel="Include private repositories"
                    value={privateRepos}
                    onValueChange={enable}
                  />
                </View>
                <Text style={type.small}>
                  {privateRepos
                    ? 'Requests full repo access, including private code.'
                    : 'Requests read and write access to public repositories.'}
                </Text>
              </>
            ) : null}
            {error ? <Text style={{ color: colors.danger }}>{error}</Text> : null}
            <Button
              label={configure ? 'Request GitHub code' : 'Sign in with GitHub'}
              tone="primary"
              onPress={() => {
                if (!configure && !id.trim()) {
                  setup(true);
                  return;
                }
                if (!id.trim()) {
                  Alert.alert('Enter the public client ID from GitHub to continue.');
                  return;
                }
                void authorize(id.trim(), privateRepos);
              }}
            />
            {!configure && id ? (
              <Button
                label="Change client or permissions"
                tone="quiet"
                onPress={() => setup(true)}
              />
            ) : null}
            {configure ? (
              <Button label="Set up later" tone="quiet" onPress={() => setup(false)} />
            ) : null}
          </>
        )}
      </View>
    </>
  );
}

const styles = StyleSheet.create({
  heading: { ...type.small, fontWeight: '600', paddingHorizontal: 6, paddingBottom: 8 },
  card: {
    backgroundColor: colors.raised,
    padding: 16,
    borderRadius: 20,
    gap: 12,
    marginBottom: 24,
  },
  code: { ...type.title, fontSize: 22, letterSpacing: 2, textAlign: 'center', paddingVertical: 8 },
  field: { backgroundColor: colors.chosen, borderRadius: 12, minHeight: 48, paddingHorizontal: 12 },
  row: { flexDirection: 'row', gap: 8, alignItems: 'center' },
});
