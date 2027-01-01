import * as Clipboard from 'expo-clipboard';
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import {
  KeyboardAvoidingView,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
  type LayoutChangeEvent,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
  type ScrollViewInstance,
} from 'react-native';
import { Button, IconButton, JumpButton, Notice } from '../ui/common.tsx';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import type { DirectContext } from './context.ts';
import { TerminalController, type TerminalViewState } from './terminal/controller.ts';
import {
  CONTROL_KEYS,
  DEFAULT_COLS,
  DEFAULT_ROWS,
  RESIZE_PRESETS,
  type TerminalContext,
} from './terminal/protocol.ts';

function scopeKeyFor(context: TerminalContext): string {
  const perms = [...context.permissions].sort();
  return JSON.stringify([
    context.sessionId,
    context.projectId,
    context.threadId,
    context.cwd,
    perms,
    context.worktreePath ?? context.thread?.worktreePath ?? null,
  ]);
}

function statusSummary(state: TerminalViewState): { label: string; color: string } {
  if (state.phase === 'unauthorized') return { label: 'Permission denied', color: colors.danger };
  if (state.phase === 'attaching') return { label: 'Connecting…', color: colors.warning };
  if (state.phase === 'detached') return { label: 'Detached', color: colors.danger };
  const active = state.active;
  if (!active) {
    return state.permissions.canOperate
      ? { label: 'Ready', color: colors.muted }
      : { label: 'Read only', color: colors.muted };
  }
  if (active.status === 'running') {
    const parts = [active.mode === 'observe' ? 'Observing' : 'Running', active.label];
    if (active.pid) parts.push(`PID ${active.pid}`);
    if (active.busy) parts.push('busy');
    return { label: parts.join(' · '), color: colors.ok };
  }
  if (active.exitSignal !== null) {
    return { label: `Exited (signal ${active.exitSignal})`, color: colors.warning };
  }
  if (active.exitCode !== null) {
    return { label: `Exited (${active.exitCode})`, color: colors.warning };
  }
  return { label: 'Exited', color: colors.warning };
}

function shortCwd(cwd: string): string {
  if (!cwd || cwd === '/') return cwd;
  const parts = cwd.split('/').filter(Boolean);
  return parts.length > 2 ? `…/${parts.slice(-2).join('/')}` : cwd;
}

export default function Terminal({ context }: { context: DirectContext }) {
  const terminalContext = context as TerminalContext;
  const scopeKey = scopeKeyFor(terminalContext);

  const controller = useMemo(
    () => new TerminalController(terminalContext),
    // Recreate controller strictly on scope/session/permission/cwd changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [scopeKey],
  );

  useEffect(() => {
    controller.start();
    return () => controller.dispose();
  }, [controller]);

  const subscribe = useCallback(
    (listener: () => void) => controller.subscribe(listener),
    [controller],
  );
  const getSnapshot = useCallback(() => controller.getSnapshot(), [controller]);
  const state = useSyncExternalStore(subscribe, getSnapshot, getSnapshot);

  const [input, setInput] = useState('');
  const [following, setFollowing] = useState(true);
  const [manualSize, setManualSize] = useState(false);
  const [showResize, setShowResize] = useState(false);
  const fitRef = useRef<{ cols: number; rows: number } | null>(null);
  const scrollRef = useRef<ScrollViewInstance>(null);
  const followingRef = useRef(true);

  useEffect(() => {
    setInput('');
    setFollowing(true);
    followingRef.current = true;
    setManualSize(false);
    setShowResize(false);
  }, [controller]);

  const active = state.active;
  const running = active?.status === 'running';
  const attached = state.phase === 'attached' && active !== null;
  const writable =
    attached &&
    running &&
    active.mode === 'attach' &&
    state.permissions.canOperate &&
    active.pid !== null &&
    active.pid > 0;

  const badge = statusSummary(state);

  const handleLayout = useCallback(
    (event: LayoutChangeEvent) => {
      const { width, height } = event.nativeEvent.layout;
      if (width <= 0 || height <= 0) return;
      const cols = Math.max(20, Math.min(200, Math.floor((width - 24) / 7.8)));
      const rows = Math.max(6, Math.min(120, Math.floor((height - 20) / 19)));
      fitRef.current = { cols, rows };
      if (!manualSize && writable && (active.cols !== cols || active.rows !== rows)) {
        void controller.resize(cols, rows);
      }
    },
    [active, controller, manualSize, writable],
  );

  const handleScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const { contentOffset, contentSize, layoutMeasurement } = event.nativeEvent;
    const atEnd = contentSize.height - contentOffset.y - layoutMeasurement.height < 24;
    followingRef.current = atEnd;
    setFollowing(atEnd);
  }, []);

  const scrollToEnd = useCallback(() => {
    followingRef.current = true;
    setFollowing(true);
    scrollRef.current?.scrollToEnd({ animated: false });
  }, []);

  const sendLine = useCallback(async () => {
    if (!writable || state.pendingWrite) return;
    const ok = await controller.sendInput(`${input}\r`);
    if (ok) {
      setInput('');
      scrollToEnd();
    }
  }, [controller, input, scrollToEnd, state.pendingWrite, writable]);

  const sendRaw = useCallback(async () => {
    if (!writable || state.pendingWrite || input.length === 0) return;
    const ok = await controller.sendInput(input);
    if (ok) {
      setInput('');
      scrollToEnd();
    }
  }, [controller, input, scrollToEnd, state.pendingWrite, writable]);

  const copyOutput = useCallback(() => {
    if (!state.output) return;
    void Clipboard.setStringAsync(state.output);
    terminalContext.notice('Terminal output copied.');
  }, [state.output, terminalContext]);

  const openTerminal = useCallback(() => {
    setManualSize(false);
    const fit = fitRef.current;
    controller.openNew(fit?.cols ?? DEFAULT_COLS, fit?.rows ?? DEFAULT_ROWS);
  }, [controller]);

  const reconnectTerminal = useCallback(() => {
    const fit = manualSize ? null : fitRef.current;
    controller.reconnect(fit?.cols ?? active?.cols ?? DEFAULT_COLS, fit?.rows ?? active?.rows ?? DEFAULT_ROWS);
  }, [active, controller, manualSize]);

  return (
    <KeyboardAvoidingView
      behavior={Platform.OS === 'ios' ? 'padding' : undefined}
      style={styles.container}
    >
      <View style={styles.header}>
        <View style={styles.heading}>
          <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.title}>
            Terminal
          </Text>
          <Text maxFontSizeMultiplier={CHROME_SCALE} numberOfLines={1} style={[styles.status, { color: badge.color }]}>
            {badge.label}
          </Text>
          <Text maxFontSizeMultiplier={CHROME_SCALE} numberOfLines={1} style={styles.cwd}>
            {shortCwd(terminalContext.cwd)}
          </Text>
        </View>
        <View style={styles.actions}>
          {state.permissions.canOperate &&
          state.phase !== 'unauthorized' &&
          state.phase !== 'attaching' &&
          !(attached && running) ? (
            <Button label="Open" tone="primary" onPress={openTerminal} style={styles.compactButton} />
          ) : null}
          {active && state.phase === 'detached' && (state.permissions.canOperate || state.permissions.canRead) ? (
            <Button label="Reconnect" tone="plain" onPress={reconnectTerminal} style={styles.compactButton} />
          ) : null}
          {state.output ? (
            <IconButton label="Copy terminal output" icon="copy-outline" onPress={copyOutput} />
          ) : null}
          {writable ? (
            <IconButton
              label={showResize ? 'Hide size presets' : 'Resize terminal'}
              icon="resize-outline"
              onPress={() => setShowResize((prev) => !prev)}
            />
          ) : null}
          {attached && active.mode === 'attach' && state.permissions.canOperate ? (
            <Button
              label="Clear"
              tone="plain"
              disabled={state.pendingClear || state.pendingClose}
              onPress={() => void controller.clear()}
              style={styles.compactButton}
            />
          ) : null}
          {active &&
          state.permissions.canOperate &&
          (state.phase === 'attached' || state.phase === 'detached') ? (
            <Button
              label="Close"
              tone="danger"
              disabled={state.pendingClose}
              onPress={() => controller.armClose()}
              style={styles.compactButton}
            />
          ) : null}
        </View>
      </View>

      {state.confirmingClose ? (
        <View style={styles.confirmCard}>
          <Notice text="Close this terminal session? Any running process will stop." tone="warning" />
          <View style={styles.confirmRow}>
            <Button
              label="Cancel"
              tone="plain"
              disabled={state.pendingClose}
              onPress={() => controller.cancelClose()}
              style={styles.confirmButton}
            />
            <Button
              label={state.pendingClose ? 'Closing…' : 'Close terminal'}
              tone="danger"
              disabled={state.pendingClose}
              onPress={() => void controller.confirmClose()}
              style={styles.confirmButton}
            />
          </View>
        </View>
      ) : null}

      {state.error ? <Notice text={state.error} tone="warning" /> : null}

      {state.sessions.length > 0 && state.permissions.canRead ? (
        <ScrollView horizontal showsHorizontalScrollIndicator={false} style={styles.sessionsStrip}>
          <View style={styles.sessionsRow}>
            {state.sessions.map((session) => {
              const verb = state.permissions.canOperate ? 'Attach' : 'Observe';
              const suffix =
                session.status === 'exited' && session.exitCode !== null
                  ? ` (${session.exitCode})`
                  : '';
              return (
                <Button
                  key={session.terminalId}
                  label={`${verb} ${session.label} · ${session.status}${suffix}`}
                  tone="plain"
                  disabled={state.phase === 'attaching'}
                  onPress={() =>
                    controller.attachSession(session.terminalId, {
                      resume: true,
                      cols: fitRef.current?.cols ?? DEFAULT_COLS,
                      rows: fitRef.current?.rows ?? DEFAULT_ROWS,
                    })
                  }
                  style={styles.compactButton}
                />
              );
            })}
          </View>
        </ScrollView>
      ) : null}

      {showResize && writable ? (
        <ScrollView horizontal showsHorizontalScrollIndicator={false} style={styles.resizeStrip}>
          <View style={styles.sessionsRow}>
            {RESIZE_PRESETS.map((preset) => (
              <Button
                key={preset.label}
                label={preset.label}
                tone="plain"
                disabled={state.pendingResize}
                onPress={() => {
                  setManualSize(true);
                  void controller.resize(preset.cols, preset.rows);
                }}
                style={styles.compactButton}
              />
            ))}
            {fitRef.current ? (
              <Button
                label={`Fit ${fitRef.current.cols}×${fitRef.current.rows}`}
                tone="plain"
                disabled={state.pendingResize}
                onPress={() => {
                  setManualSize(false);
                  if (fitRef.current) {
                    void controller.resize(fitRef.current.cols, fitRef.current.rows);
                  }
                }}
                style={styles.compactButton}
              />
            ) : null}
          </View>
        </ScrollView>
      ) : null}

      <View onLayout={handleLayout} style={styles.viewport}>
        <ScrollView
          ref={scrollRef}
          onScroll={handleScroll}
          onContentSizeChange={() => {
            if (followingRef.current) {
              scrollRef.current?.scrollToEnd({ animated: false });
            }
          }}
          scrollEventThrottle={32}
          contentContainerStyle={styles.outputContent}
        >
          {state.output ? (
            <Text selectable style={type.code}>
              {state.output}
            </Text>
          ) : (
            <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.emptyText}>
              {state.phase === 'unauthorized'
                ? 'Grant terminal access when pairing to open a shell in this workspace.'
                : state.phase === 'attaching'
                  ? 'Starting terminal session…'
                  : state.permissions.canOperate
                    ? 'Tap Open to start a shell in this thread’s workspace.'
                    : 'No active terminal output.'}
            </Text>
          )}
        </ScrollView>
        {!following && state.output ? (
          <JumpButton label="Scroll to latest terminal output" press={scrollToEnd} />
        ) : null}
      </View>

      {state.truncated ? (
        <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.truncated}>
          Showing the most recent output (display buffer limit reached).
        </Text>
      ) : null}

      {writable ? (
        <View style={styles.composer}>
          <ScrollView horizontal showsHorizontalScrollIndicator={false}>
            <View style={styles.keysRow}>
              {CONTROL_KEYS.map((item) => (
                <Pressable
                  key={item.id}
                  accessibilityRole="button"
                  accessibilityLabel={item.description}
                  accessibilityState={{ disabled: state.pendingWrite }}
                  disabled={state.pendingWrite}
                  onPress={() => void controller.sendInput(item.data)}
                  style={({ pressed }) => [
                    styles.keyButton,
                    pressed && { opacity: 0.7 },
                    state.pendingWrite && { opacity: 0.4 },
                  ]}
                >
                  <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.keyText}>
                    {item.label}
                  </Text>
                </Pressable>
              ))}
            </View>
          </ScrollView>
          <View style={styles.inputRow}>
            <TextInput
              accessibilityLabel="Terminal command or input"
              maxFontSizeMultiplier={CHROME_SCALE}
              placeholder="Enter command or text…"
              placeholderTextColor={colors.muted}
              value={input}
              onChangeText={setInput}
              onSubmitEditing={() => void sendLine()}
              autoCapitalize="none"
              autoCorrect={false}
              spellCheck={false}
              keyboardAppearance="dark"
              returnKeyType="send"
              selectionColor={colors.link}
              style={styles.input}
            />
            <Button
              label="Text"
              tone="plain"
              disabled={state.pendingWrite || input.length === 0}
              onPress={() => void sendRaw()}
              style={styles.compactButton}
            />
            <Button
              label="Run"
              tone="primary"
              disabled={state.pendingWrite}
              onPress={() => void sendLine()}
              style={styles.compactButton}
            />
          </View>
        </View>
      ) : null}
    </KeyboardAvoidingView>
  );
}

const styles = StyleSheet.create({
  container: {
    flex: 1,
    gap: 10,
    padding: 12,
    backgroundColor: colors.background,
  },
  header: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    gap: 8,
    flexWrap: 'wrap',
  },
  heading: {
    flex: 1,
    minWidth: 140,
    gap: 2,
  },
  title: {
    ...type.title,
  },
  status: {
    ...type.small,
    fontWeight: '600',
  },
  cwd: {
    ...type.small,
    fontFamily: type.code.fontFamily,
  },
  actions: {
    flexDirection: 'row',
    alignItems: 'center',
    flexWrap: 'wrap',
    gap: 6,
  },
  compactButton: {
    minHeight: 38,
    paddingHorizontal: 12,
    paddingVertical: 6,
  },
  confirmCard: {
    gap: 8,
    padding: 10,
    borderRadius: 16,
    backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
  },
  confirmRow: {
    flexDirection: 'row',
    gap: 8,
  },
  confirmButton: {
    flex: 1,
  },
  sessionsStrip: {
    maxHeight: 44,
  },
  resizeStrip: {
    maxHeight: 44,
  },
  sessionsRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
  },
  viewport: {
    flex: 1,
    minHeight: 160,
    borderRadius: 16,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    backgroundColor: colors.code,
    overflow: 'hidden',
  },
  outputContent: {
    flexGrow: 1,
    padding: 12,
  },
  emptyText: {
    ...type.small,
    textAlign: 'center',
    marginTop: 24,
  },
  truncated: {
    ...type.small,
  },
  composer: {
    gap: 8,
  },
  keysRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
  },
  keyButton: {
    minHeight: 36,
    minWidth: 44,
    paddingHorizontal: 10,
    borderRadius: 12,
    backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    alignItems: 'center',
    justifyContent: 'center',
  },
  keyText: {
    ...type.code,
    fontSize: 12,
    fontWeight: '600',
  },
  inputRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
  },
  input: {
    ...type.code,
    flex: 1,
    minHeight: 44,
    paddingHorizontal: 14,
    paddingVertical: 8,
    borderRadius: 22,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: '#ffffff26',
    backgroundColor: colors.raised,
  },
});
