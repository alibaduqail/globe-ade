import type { NavigatorScreenParams } from '@react-navigation/native';
import type { ChangedFile, Settings } from '../protocol.ts';

export type HomeTabs = {
  /** `space` narrows the list. A new thread then starts there too. */
  Threads: { space?: string } | undefined;
  Settings: undefined;
  /** A button in the tab bar that opens `NewThread`. It is never shown itself. */
  Compose: undefined;
};

/** The model and effort that the sheet handed back, for the next prompt. */
type Chosen = { chosen?: Settings };

export type Routes = {
  /** What there is before there is a computer. */
  Start: undefined;
  Pair: undefined;
  /** Signing in to Globe Connect, up to being on the list. */
  Join: undefined;
  /** Globe Connect: the devices, and leaving. */
  Account: undefined;
  Home: NavigatorScreenParams<HomeTabs> | undefined;
  Thread: { id: string } & Chosen;
  NewThread: ({ space?: string } & Chosen) | undefined;
  /** A sheet for a thread's title. */
  Rename: { id: string };
  /** What the agent of a thread changed, and one file of it. */
  Changes: { id: string };
  Change: { id: string; file: ChangedFile };
  /** `from` is the key of the route that gets `chosen`, `computer` has the models. */
  Model: { from: string; settings: Settings; computer: string };
};
