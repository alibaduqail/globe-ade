import type { NavigatorScreenParams } from '@react-navigation/native';
import type { NewThreadParams } from '../drafts.ts';
import type { ChangedFile, Settings } from '../protocol.ts';

export type HomeTabs = {
  /** The message boards. `space` is the one whose board shows. */
  MainChat: { space?: string } | undefined;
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
  /** One project over its own HTTPS address, and one thread of it. */
  Direct: undefined;
  DirectThread: { thread: string };
  Home: NavigatorScreenParams<HomeTabs> | undefined;
  /** `#main-chat` of a space, or one task of it. `post` is the one to show first. */
  Channel: { space: string; task?: number; post?: number };
  /** What agents call the user. */
  Username: undefined;
  Thread: { id: string } & Chosen;
  NewThread: NewThreadParams | undefined;
  /** A sheet for a thread's title. */
  Rename: { id: string };
  /** What the agent of a thread changed, and one file of it. */
  Changes: { id: string };
  Change: { id: string; file: ChangedFile };
  /** `from` is the key of the route that gets `chosen`, `computer` has the models. */
  Model: { from: string; settings: Settings; computer: string };
};
