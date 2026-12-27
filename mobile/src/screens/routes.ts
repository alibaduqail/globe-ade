import type { NavigatorScreenParams } from '@react-navigation/native';
import type { Settings } from '../protocol.ts';

export type HomeTabs = {
  /** `space` narrows the list. A new thread then starts there too. */
  Threads: { space?: string } | undefined;
  GitHub: { branch?: string; space?: string } | undefined;
  Activity: undefined;
  Settings: undefined;
  /** A button in the tab bar that opens `NewThread`. It is never shown itself. */
  Compose: undefined;
};

/** The model and effort that the sheet handed back, for the next prompt. */
type Chosen = { chosen?: Settings };

export type Routes = {
  Pair: undefined;
  Home: NavigatorScreenParams<HomeTabs> | undefined;
  Thread: { id: string } & Chosen;
  NewThread: ({ space?: string } & Chosen) | undefined;
  /** `from` is the key of the route that gets `chosen`. */
  Model: { from: string; settings: Settings };
};
