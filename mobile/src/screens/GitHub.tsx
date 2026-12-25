import type { NativeBottomTabScreenProps } from '@react-navigation/bottom-tabs/unstable';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ActivityIndicator,
  Alert,
  Linking,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from 'react-native';
import { github, matches, repository, type Entry, type FileChange } from '../github.ts';
import { draftKey, dropDraft, keepDraft, readDraft, type Draft } from '../githubDrafts.ts';
import { visible } from '../present.ts';
import { GitHubAccount, useGitHubAccount } from '../ui/Accounts.tsx';
import { Button } from '../ui/common.tsx';
import { Menu } from '../ui/Menu.tsx';
import { client, useClient } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';
import type { HomeTabs } from './routes.ts';

type Session = { repo: string; token: string; oauth?: boolean };
type Props = NativeBottomTabScreenProps<HomeTabs, 'GitHub'>;
type API = ReturnType<typeof github>;

/**
 * A tab stays mounted, and each space has its own repository. So another space
 * starts over, or a new pull request would go to the repository of the last one.
 */
export function GitHubScreen(props: Props) {
  return <Repository key={props.route.params?.space ?? ''} {...props} />;
}

function Repository({ route, navigation }: Props) {
  const { spaces } = useClient();
  const account = useGitHubAccount();
  useEffect(() => client.openList(), []);
  const { space, branch } = route.params ?? {};
  const project = spaces.find((s) => s.id === space);
  const [name, setName] = useState('');
  const [secret, setSecret] = useState('');
  const [selected, connect] = useState<Session>();
  // Drop the old credential immediately, even before effects run on sign-out.
  const session = selected?.oauth && selected.token !== account?.token ? undefined : selected;
  const [error, setError] = useState('');
  useEffect(() => {
    connect(undefined);
    setSecret('');
    setError('');
  }, [account]);

  function reset() {
    connect(undefined);
    setSecret('');
    setError('');
  }

  return (
    <ScrollView
      contentInsetAdjustmentBehavior="automatic"
      keyboardShouldPersistTaps="handled"
      automaticallyAdjustKeyboardInsets
      contentContainerStyle={styles.page}
    >
      <GitHubAccount />
      {project ? <Text style={type.small}>Thread project · {visible(project.name)}</Text> : null}
      {branch && session ? (
        <Button
          label={'Clear branch filter · ' + visible(branch)}
          onPress={() => navigation.setParams({ branch: undefined })}
        />
      ) : null}
      {session ? (
        <>
          <View style={styles.row}>
            <Text selectable style={[type.title, styles.grow]}>
              {session.repo}
            </Text>
            <Button label="Disconnect" tone="quiet" onPress={reset} />
          </View>
          <Inbox key={JSON.stringify([space, branch])} session={session} branch={branch} />
        </>
      ) : (
        <>
          <Text style={type.title}>Open a repository</Text>
          {branch ? <Text style={type.small}>Branch · {visible(branch)}</Text> : null}
          <Text style={type.small}>
            {account
              ? 'Open a repository as @' + account.login + '.'
              : 'Public repositories work without a token.'}
          </Text>
          <Field label="owner/repository" value={name} set={setName} />
          {!account && (
            <>
              <Text style={type.small}>
                For private repositories or posting, use a fine-grained token limited to this
                repository. The phone sends it directly to GitHub and keeps it in memory until
                disconnect or unpair.
              </Text>
              <Field label="Optional GitHub token" value={secret} set={setSecret} secret />
            </>
          )}
          {error ? <Text style={styles.error}>{error}</Text> : null}
          <Button
            label="Open repository"
            tone="primary"
            onPress={() => {
              try {
                connect({
                  repo: repository(name),
                  token: account?.token ?? secret.trim(),
                  oauth: !!account,
                });
                setSecret('');
              } catch (e) {
                setError(message(e));
              }
            }}
          />
        </>
      )}
    </ScrollView>
  );
}

function message(error: unknown) {
  return error instanceof Error ? error.message : 'Couldn’t reach GitHub.';
}

function Field({
  label,
  value,
  set,
  secret = false,
  multiline = false,
}: {
  label: string;
  value: string;
  set: (value: string) => void;
  secret?: boolean;
  multiline?: boolean;
}) {
  return (
    <TextInput
      accessibilityLabel={label}
      placeholder={label}
      placeholderTextColor={colors.muted}
      value={value}
      onChangeText={set}
      autoCapitalize="none"
      autoCorrect={false}
      secureTextEntry={secret}
      textContentType={secret ? 'none' : undefined}
      autoComplete="off"
      multiline={multiline}
      style={[type.body, styles.input, multiline && { minHeight: 90 }]}
    />
  );
}

function Choices({
  items,
  selected,
  choose,
}: {
  items: string[];
  selected: string;
  choose: (item: string) => void;
}) {
  return (
    <Menu
      label={selected}
      style={styles.chip}
      items={items.map((label) => ({
        label,
        on: label === selected,
        onPress: () => choose(label),
      }))}
    >
      <Text style={type.label}>{selected} ⌄</Text>
    </Menu>
  );
}

/** Discard late replies when the user changes tabs, pages or repository. */
function useRead<T>(read: (api: API) => Promise<T>, session: Session, enabled = true) {
  const [reload, setReload] = useState(0);
  const [data, setData] = useState<T>();
  const [error, setError] = useState('');
  useEffect(() => {
    if (!enabled) return;
    const controller = new AbortController();
    const { signal } = controller;
    setData(undefined);
    setError('');
    read(github(session.repo, session.token, signal)).then(
      (result) => {
        if (!signal.aborted) setData(result);
      },
      (problem) => {
        if (!signal.aborted) setError(message(problem));
      },
    );
    return () => controller.abort();
  }, [reload, session, read, enabled]);
  return { data, error, refresh: () => setReload((value) => value + 1) };
}

function Inbox({ session, branch }: { session: Session; branch?: string }) {
  const [view, setView] = useState<'inbox' | 'history' | 'files'>('inbox');
  const [kind, setKind] = useState('Pull requests');
  const [state, setState] = useState('Open');
  const [draft, setDraft] = useState('All PRs');
  const [page, setPage] = useState(1);
  const [search, setSearch] = useState('');
  const [entry, open] = useState<Entry>();
  const [writing, compose] = useState(false);
  const pulls = kind === 'Pull requests';
  const read = useCallback(
    (api: API) => api.list(pulls, state.toLowerCase(), page, branch),
    [pulls, state, page, branch],
  );
  const { data, error, refresh } = useRead(read, session, view === 'inbox' && !writing && !entry);
  const shown = data?.entries.filter((e) =>
    matches(e, search, pulls ? draft : 'All', pulls ? branch : undefined),
  );

  if (view === 'files')
    return <Files session={session} branch={branch} close={() => setView('inbox')} />;
  if (view === 'history')
    return <History session={session} branch={branch} close={() => setView('inbox')} />;
  if (writing)
    return (
      <Write
        session={session}
        pulls={pulls}
        branch={branch}
        close={(created) => {
          compose(false);
          if (created) open(created);
        }}
      />
    );
  if (entry) return <Details session={session} entry={entry} close={() => open(undefined)} />;

  return (
    <>
      <View style={styles.row}>
        <Choices
          items={['Pull requests', 'Issues']}
          selected={kind}
          choose={(next) => {
            setPage(1);
            setKind(next);
            setSearch('');
          }}
        />
        <Choices
          items={['Open', 'Closed', 'All']}
          selected={state}
          choose={(next) => {
            setPage(1);
            setState(next);
          }}
        />
        {pulls ? (
          <Choices items={['All PRs', 'Drafts', 'Ready']} selected={draft} choose={setDraft} />
        ) : null}
      </View>
      <Field label="Search this page" value={search} set={setSearch} />
      <View style={styles.row}>
        <Button label="Files" onPress={() => setView('files')} />
        <Button label="Branches & commits" onPress={() => setView('history')} />
        <Button label="Refresh" tone="quiet" onPress={refresh} />
        <Button
          label={pulls ? 'New pull request' : 'New issue'}
          tone="primary"
          onPress={() => compose(true)}
        />
      </View>
      {error ? (
        <Text style={styles.error}>{error}</Text>
      ) : !shown ? (
        <ActivityIndicator />
      ) : !shown.length ? (
        <Text style={type.small}>
          No matching {kind.toLowerCase()} on page {page}.
        </Text>
      ) : null}
      {shown?.map((e) => (
        <Pressable
          accessibilityRole="button"
          key={e.number}
          onPress={() => open(e)}
          style={({ pressed }) => [styles.card, pressed && { backgroundColor: colors.chosen }]}
        >
          <Text style={type.small}>
            #{e.number} · {e.user?.login} · {new Date(e.updated_at).toLocaleDateString()}
          </Text>
          <Text style={type.title}>{visible(e.title)}</Text>
          {e.head ? (
            <Text style={type.code}>
              {visible(e.head.ref)} → {visible(e.base!.ref)}
            </Text>
          ) : null}
          <Text style={{ color: e.state === 'open' ? colors.ok : colors.muted }}>
            {[e.draft ? 'Draft' : e.state, ...e.labels.map((l) => visible(l.name))].join('  ·  ')}
          </Text>
        </Pressable>
      ))}
      {page > 1 || data?.more ? (
        <View style={styles.row}>
          <Button label="Previous" disabled={page === 1} onPress={() => setPage(page - 1)} />
          <Text style={type.small}>{page}</Text>
          <Button label="Next" disabled={!data?.more} onPress={() => setPage(page + 1)} />
        </View>
      ) : null}
    </>
  );
}

const styles = StyleSheet.create({
  page: { padding: 16, paddingBottom: 48, gap: 14 },
  row: { flexDirection: 'row', flexWrap: 'wrap', gap: 8, alignItems: 'center' },
  grow: { flex: 1 },
  card: { backgroundColor: colors.raised, borderRadius: 16, gap: 8, padding: 14 },
  input: { backgroundColor: colors.raised, padding: 12, borderRadius: 12, minHeight: 46 },
  chip: {
    paddingHorizontal: 12,
    minHeight: 44,
    justifyContent: 'center',
    borderRadius: 22,
    backgroundColor: colors.chosen,
  },
  error: { ...type.body, color: colors.danger },
});

function Details({ session, entry, close }: { session: Session; entry: Entry; close: () => void }) {
  const [tab, select] = useState('Overview');
  const [commenting, setCommenting] = useState(false);
  const [version, reload] = useState(0);
  const number = entry.number;
  const pull = !!entry.head;
  const path = `https://github.com/${session.repo}/${pull ? 'pull' : 'issues'}/${number}`;
  const read = useCallback(
    async (api: API) => {
      if (tab === 'Conversation') return { notes: await api.comments(number) };
      if (tab === 'Reviews') return { notes: await api.reviews(number) };
      if (tab === 'Inline') return { notes: await api.inline(number) };
      if (tab === 'Files') return { files: await api.files(number) };
      if (tab === 'Checks')
        return { runs: (await api.checks((await api.details(number)).head!.sha)).check_runs };
      return { item: pull ? await api.details(number) : entry };
    },
    [entry, number, pull, tab, version],
  );
  const { data, error, refresh } = useRead(read, session);
  const item = data?.item;

  if (commenting)
    return (
      <Write
        session={session}
        pulls={pull}
        number={number}
        close={(_, posted) => {
          setCommenting(false);
          if (posted) {
            select('Conversation');
            reload((v) => v + 1);
          }
        }}
      />
    );

  return (
    <>
      <View style={styles.row}>
        <Button label="‹ Inbox" onPress={close} />
        <Button
          label="Open on GitHub"
          tone="quiet"
          onPress={() =>
            void Linking.openURL(path).catch(() => Alert.alert('Couldn’t open GitHub'))
          }
        />
      </View>
      <Text style={type.small}>
        #{number} · {entry.user?.login}
      </Text>
      <Text selectable style={type.title}>
        {visible(item?.title ?? entry.title)}
      </Text>
      <View style={styles.row}>
        <Choices
          items={
            pull
              ? ['Overview', 'Conversation', 'Files', 'Checks', 'Reviews', 'Inline']
              : ['Overview', 'Conversation']
          }
          selected={tab}
          choose={select}
        />
        <Button label="Refresh" tone="quiet" onPress={refresh} />
        <Button label="Comment" tone="primary" onPress={() => setCommenting(true)} />
      </View>
      {error ? <Text style={styles.error}>{error}</Text> : !data ? <ActivityIndicator /> : null}
      {item ? (
        <View style={styles.card}>
          <Text style={type.label}>
            {item.merged_at ? 'Merged' : item.draft ? 'Draft' : item.state}
          </Text>
          {item.head ? (
            <>
              <Text selectable style={type.code}>
                {visible(item.head.ref)} → {visible(item.base!.ref)}
              </Text>
              <Text style={type.small}>
                {item.changed_files} files{' '}
                <Text style={{ color: colors.ok }}>+{item.additions}</Text>{' '}
                <Text style={{ color: colors.danger }}>−{item.deletions}</Text>
              </Text>
            </>
          ) : null}
          <Text selectable style={type.body}>
            {visible(item.body || 'No description.')}
          </Text>
        </View>
      ) : null}
      {data?.notes?.map((note) => (
        <View key={note.id} style={styles.card}>
          <Text style={type.small}>
            {note.user?.login} {note.state} {visible(note.path ?? '')}
          </Text>
          <Text selectable style={type.body}>
            {visible(note.body ?? '')}
          </Text>
        </View>
      ))}
      <Changes files={data?.files} />
      {data?.runs?.map((run) => (
        <View key={run.id} style={styles.card}>
          <Text style={type.label}>{visible(run.name)}</Text>
          <Text style={{ color: run.conclusion === 'success' ? colors.ok : colors.warning }}>
            {run.conclusion ?? run.status}
          </Text>
        </View>
      ))}
      {data && !item ? (
        <Text style={type.small}>
          Showing up to the first 100 results ·{' '}
          {data.notes?.length ?? data.files?.length ?? data.runs?.length} loaded
        </Text>
      ) : null}
    </>
  );
}

function Patch({ patch }: { patch: string }) {
  const [expanded, toggle] = useState(false);
  return (
    <>
      <Button label={expanded ? 'Hide diff' : 'View diff'} onPress={() => toggle(!expanded)} />
      {expanded ? (
        <ScrollView horizontal>
          <Text selectable style={type.code}>
            {visible(patch)
              .split('\n')
              .map((line, i) => (
                <Text
                  key={i}
                  style={{
                    color: line.startsWith('+')
                      ? colors.ok
                      : line.startsWith('-')
                        ? colors.danger
                        : colors.text,
                  }}
                >
                  {line + '\n'}
                </Text>
              ))}
          </Text>
        </ScrollView>
      ) : null}
    </>
  );
}

function Write({
  session,
  pulls,
  number,
  branch,
  close,
}: {
  session: Session;
  pulls: boolean;
  number?: number;
  branch?: string;
  close: (created?: Entry, posted?: boolean) => void;
}) {
  const key = draftKey(session.repo, number ?? (pulls ? 'pull' : 'issue'), branch);
  const [{ title, body, base, head, ready }, setDraft] = useState(() => readDraft(key, branch));
  const edit = (changes: Partial<Draft>) => setDraft(keepDraft(key, changes, branch));
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const pending = useRef<AbortController | null>(null);
  useEffect(() => () => pending.current?.abort(), []);
  const creatingPull = pulls && !number;
  const action = number ? 'Post comment' : pulls ? 'Create pull request' : 'Create issue';
  const valid = number
    ? body.trim()
    : title.trim() && (!pulls || (head.trim() && base.trim() && head.trim() !== base.trim()));

  async function submit() {
    if (pending.current || !valid) return;
    const controller = new AbortController();
    pending.current = controller;
    setBusy(true);
    setError('');
    const api = github(session.repo, session.token, controller.signal);
    try {
      if (number) {
        await api.comment(number, body);
        dropDraft(key);
        if (!controller.signal.aborted) close(undefined, true);
      } else {
        const result = await api.create(
          title.trim(),
          body,
          creatingPull
            ? { head: head.trim(), base: base.trim(), draft: !ready }
            : undefined,
        );
        dropDraft(key);
        if (!controller.signal.aborted) close(result);
      }
    } catch (problem) {
      if (!controller.signal.aborted) setError(message(problem) + ' Check GitHub before retrying.');
    } finally {
      pending.current = null;
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  return (
    <>
      <Text style={type.title}>
        {action}
        {number ? ' #' + number : ''}
      </Text>
      {creatingPull ? (
        <>
          <Field label="Pushed source branch" value={head} set={(head) => edit({ head })} />
          <Field label="Target branch" value={base} set={(base) => edit({ base })} />
          <Choices
            items={['Draft', 'Ready']}
            selected={ready ? 'Ready' : 'Draft'}
            choose={(mode) => edit({ ready: mode === 'Ready' })}
          />
        </>
      ) : null}
      {!number ? <Field label="Title" value={title} set={(title) => edit({ title })} /> : null}
      <Field
        label={number ? 'Comment' : 'Description'}
        value={body}
        set={(body) => edit({ body })}
        multiline
      />
      {error ? <Text style={styles.error}>{error}</Text> : null}
      <Button
        label={action}
        tone="primary"
        disabled={!valid || busy}
        onPress={() => {
          if (!session.token)
            return Alert.alert(
              'Sign in with GitHub or reconnect with a token to post.',
              'Your text is kept. Open this form again to send it.',
            );
          Alert.alert(action + '?', session.repo + (number ? '#' + number : ' · ' + title), [
            { text: 'Cancel', style: 'cancel' },
            { text: action, onPress: () => void submit() },
          ]);
        }}
      />
      <Button
        label="Cancel"
        disabled={busy}
        onPress={() => {
          dropDraft(key);
          close();
        }}
      />
    </>
  );
}

function Changes({ files }: { files?: FileChange[] }) {
  return (
    <>
      {files?.map((file) => (
        <View key={file.filename} style={styles.card}>
          <Text selectable style={type.label}>
            {visible(file.filename)}
          </Text>
          <Text style={type.small}>
            {file.status} · +{file.additions} −{file.deletions}
          </Text>
          {file.patch ? (
            <Patch patch={file.patch} />
          ) : (
            <Text style={type.small}>Diff unavailable. Open on GitHub for details.</Text>
          )}
        </View>
      ))}
    </>
  );
}

function History({
  session,
  branch,
  close,
}: {
  session: Session;
  branch?: string;
  close: () => void;
}) {
  const [ref, setRef] = useState<string | undefined>(branch);
  const [page, setPage] = useState(1);
  const [sha, setSha] = useState('');
  const [query, filter] = useState('');
  const read = useCallback(
    async (api: API) => {
      if (sha) return { commit: await api.commit(sha) };
      if (ref === undefined) return { branches: await api.branches(page) };
      return { commits: await api.commits(ref, page) };
    },
    [ref, page, sha],
  );
  const { data, error, refresh } = useRead(read, session);
  const count = data?.branches?.length ?? data?.commits?.length ?? 0;
  function switchBranch(next?: string) {
    setPage(1);
    filter('');
    setRef(next);
  }
  const wanted = query.trim().toLowerCase();
  return (
    <>
      <View style={styles.row}>
        <Button label="‹ Inbox" onPress={close} />
        <Button label="Refresh" tone="quiet" onPress={refresh} />
      </View>
      {sha ? (
        <>
          <Button label="‹ Commits" onPress={() => setSha('')} />
          <Text selectable style={type.code}>
            {sha}
          </Text>
          <Text selectable style={type.label}>
            {visible(data?.commit?.commit.message ?? '')}
          </Text>
          <Changes files={data?.commit?.files} />
        </>
      ) : (
        <>
          {ref === undefined ? (
            <Button label="Default branch history" onPress={() => switchBranch('')} />
          ) : (
            <Button label="‹ Branches" onPress={() => switchBranch()} />
          )}
          <Text style={type.title}>
            {ref === undefined ? 'Branches' : visible(ref || 'Latest commits')}
          </Text>
          <Field label="Filter this page" value={query} set={filter} />
          {data?.branches
            ?.filter((b) => b.name.toLowerCase().includes(wanted))
            .map((b) => (
              <Pressable
                accessibilityRole="button"
                key={b.name}
                style={styles.card}
                onPress={() => switchBranch(b.name)}
              >
                <Text style={type.label}>{visible(b.name)}</Text>
                <Text style={type.small}>
                  {b.commit.sha.slice(0, 8)} {b.protected ? '· Protected' : ''}
                </Text>
              </Pressable>
            ))}
          {data?.commits
            ?.filter((c) =>
              [c.sha, c.commit.message, c.commit.author?.name]
                .join(' ')
                .toLowerCase()
                .includes(wanted),
            )
            .map((c) => (
              <Pressable
                accessibilityRole="button"
                key={c.sha}
                style={styles.card}
                onPress={() => setSha(c.sha)}
              >
                <Text style={type.small}>
                  {c.sha.slice(0, 8)} · {visible(c.commit.author?.name ?? '')}
                </Text>
                <Text style={type.label}>{visible(c.commit.message.split('\n')[0]!)}</Text>
              </Pressable>
            ))}
          {count === 30 || page > 1 ? (
            <View style={styles.row}>
              <Button label="Previous" disabled={page === 1} onPress={() => setPage(page - 1)} />
              <Text style={type.small}>{page}</Text>
              <Button label="Next" disabled={count < 30} onPress={() => setPage(page + 1)} />
            </View>
          ) : null}
        </>
      )}
      {error ? <Text style={styles.error}>{error}</Text> : !data ? <ActivityIndicator /> : null}
    </>
  );
}

function Files({
  session,
  branch,
  close,
}: {
  session: Session;
  branch?: string;
  close: () => void;
}) {
  const [path, enter] = useState('');
  const [filter, search] = useState('');
  const read = useCallback((api: API) => api.contents(path, branch ?? ''), [path, branch]);
  const { data, error, refresh } = useRead(read, session);
  const parent = path.split('/').slice(0, -1).join('/');
  const wanted = filter.toLowerCase();
  const nodes = Array.isArray(data)
    ? data.filter((node) => node.name.toLowerCase().includes(wanted))
    : [];
  const file = data && !Array.isArray(data) ? data : null;
  function visit(next: string) {
    enter(next);
    search('');
  }
  return (
    <>
      <View style={styles.row}>
        <Button label="‹ Inbox" onPress={close} />
        {path ? <Button label="Up a folder" onPress={() => visit(parent)} /> : null}
        <Button label="Refresh" tone="quiet" onPress={refresh} />
      </View>
      <Text selectable style={type.code}>
        {visible(path || '/')}
      </Text>
      {error ? <Text style={styles.error}>{error}</Text> : !data ? <ActivityIndicator /> : null}
      {Array.isArray(data) ? (
        <Field label="Filter this folder" value={filter} set={search} />
      ) : null}
      {Array.isArray(data) && !nodes.length ? (
        <Text style={type.small}>No matching files</Text>
      ) : null}
      {nodes.map((node) => (
        <Pressable
          key={node.path}
          accessibilityRole="button"
          style={styles.card}
          onPress={() => visit(node.path)}
        >
          <Text style={type.label}>{visible(node.name)}</Text>
          <Text style={type.small}>{node.type === 'dir' ? 'Folder' : node.size + ' bytes'}</Text>
        </Pressable>
      ))}
      {file ? <FileText content={file.content} size={file.size} /> : null}
    </>
  );
}

function FileText({ content, size }: { content?: string; size: number }) {
  const text = useMemo(() => {
    if (content === undefined || size > 128 * 1024) return;
    try {
      const bytes = Uint8Array.from(atob(content.replace(/\s/g, '')), (c) => c.charCodeAt(0));
      if (bytes.includes(0) || bytes.length !== size) return;
      return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
    } catch {
      return;
    }
  }, [content, size]);
  if (text === undefined)
    return <Text style={type.small}>Preview supports UTF-8 text files up to 128 KiB.</Text>;
  return (
    <ScrollView horizontal>
      <Text selectable style={type.code}>
        {visible(text || 'Empty file')}
      </Text>
    </ScrollView>
  );
}
