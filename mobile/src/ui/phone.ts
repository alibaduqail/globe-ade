// The one client of the app, and what the screens read from the phone.

import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import { AccessibilityInfo, AppState, Keyboard, Platform } from 'react-native';
import type { ClientState } from '../client.ts';
import { createPhoneClient } from '../platform.ts';
import { needs } from '../present-boards.ts';
import { isConnected } from '../present-connect.ts';
import type { ModelGroup } from '../protocol.ts';

export const client = createPhoneClient();

/** Tells React of changes once per frame, however fast a reply streams. */
function subscribe(changed: () => void) {
  let frame: number | null = null;
  const stop = client.subscribe(() => {
    frame ??= requestAnimationFrame(() => {
      frame = null;
      changed();
    });
  });
  return () => {
    stop();
    if (frame !== null) cancelAnimationFrame(frame);
  };
}

export const useClient = (): ClientState => useSyncExternalStore(subscribe, client.getState);

/** How much waits for the user on the boards. Redraws only when that changes. */
export const useNeedCount = (): number => useSyncExternalStore(subscribe, needCount);
function needCount(): number {
  const { boards, seen } = client.getState();
  return boards.reduce((sum, board) => sum + needs(board, seen).length, 0);
}

const NO_MODELS: ModelGroup[] = [];
const models = new Map<string, ModelGroup[]>();

/** The models that the accounts of one computer offer. `refresh` asks again. */
export function useModels(computer: string | undefined): {
  groups: ModelGroup[];
  refresh: () => void;
} {
  const [, redraw] = useState(0);
  const connected = isConnected(useClient().computers.find((one) => one.key === computer));
  const refresh = useCallback(() => {
    if (computer === undefined || !connected) return;
    void client.listModels(computer).then((reply) => {
      if (reply.kind !== 'result' || reply.result.kind !== 'models') return;
      models.set(computer, reply.result.groups);
      redraw((n) => n + 1);
    });
  }, [computer, connected]);
  useEffect(refresh, [refresh]);
  return { groups: models.get(computer ?? '') ?? NO_MODELS, refresh };
}

export function useReduceMotion(): boolean {
  const [reduce, setReduce] = useState(false);
  useEffect(() => {
    void AccessibilityInfo.isReduceMotionEnabled().then(setReduce);
    const listener = AccessibilityInfo.addEventListener('reduceMotionChanged', setReduce);
    return () => listener.remove();
  }, []);
  return reduce;
}

/** Whether the app is in front, so that someone can be reading it. */
export function useAppActive(): boolean {
  const [active, setActive] = useState(AppState.currentState === 'active');
  useEffect(() => {
    const listener = AppState.addEventListener('change', (next) => setActive(next === 'active'));
    return () => listener.remove();
  }, []);
  return active;
}

/** How much of the window's end the keyboard covers, 0 while it is hidden. */
export function useKeyboardHeight(): number {
  const [height, setHeight] = useState(() => Keyboard.metrics()?.height ?? 0);
  useEffect(() => {
    // Android has no "will" events.
    const when = Platform.OS === 'ios' ? 'Will' : 'Did';
    const up = Keyboard.addListener(`keyboard${when}Show`, (event) => {
      Keyboard.scheduleLayoutAnimation(event);
      setHeight(event.endCoordinates.height);
    });
    const down = Keyboard.addListener(`keyboard${when}Hide`, (event) => {
      Keyboard.scheduleLayoutAnimation(event);
      setHeight(0);
    });
    return () => {
      up.remove();
      down.remove();
    };
  }, []);
  return height;
}

/** The time, told again every minute, for text that says how long ago. */
export function useMinute(): number {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(timer);
  }, []);
  return now;
}
