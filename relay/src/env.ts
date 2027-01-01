// The bindings and settings of the Worker, and what its parts share.

import type { Account } from './account.ts';
import type { Assistant, AssistantCode } from './assistant.ts';
import type { SignIn } from './sign-in.ts';

export type Env = {
  ACCOUNT: DurableObjectNamespace<Account>;
  SIGN_IN: DurableObjectNamespace<SignIn>;
  SIGN_IN_LIMIT: RateLimit;
  CONNECT_LIMIT: RateLimit;
  SIGN_IN_WIDE_LIMIT: RateLimit;
  CONNECT_WIDE_LIMIT: RateLimit;
  ASSISTANT: DurableObjectNamespace<Assistant>;
  ASSISTANT_CODE: DurableObjectNamespace<AssistantCode>;
  /** What the servers of the makers ask, for each of their addresses. */
  MAKER_LIMIT: RateLimit;
  MAKER_WIDE_LIMIT: RateLimit;
  /** Codes that a person types, for each address. */
  CODE_LIMIT: RateLimit;
  CODE_WIDE_LIMIT: RateLimit;
  /** The calls of one assistant. */
  CALL_LIMIT: RateLimit;
  /** The key that turns a GitHub or Apple number into an account. A secret. */
  ACCOUNT_KEY: string;
  /** Who may use this relay, such as `github:583231, github:9919`. Without it, everyone. */
  ALLOWED?: string;
  GITHUB_CLIENT_ID?: string;
  GITHUB_CLIENT_SECRET?: string;
  APPLE_CLIENT_ID?: string;
  APPLE_TEAM_ID?: string;
  APPLE_KEY_ID?: string;
  APPLE_PRIVATE_KEY?: string;
  /** The key for alerts to iPhones, its number, its team and the app's bundle id. */
  APNS_KEY?: string;
  APNS_KEY_ID?: string;
  APNS_TEAM_ID?: string;
  APNS_TOPIC?: string;
  /** Where the providers are, if not at their own addresses. */
  GITHUB_URL?: string;
  GITHUB_API_URL?: string;
  APPLE_URL?: string;
  APNS_URL?: string;
  /** Where the tests catch what wakes an assistant. */
  WAKE_URL?: string;
  /** What one account may pass on in a day, if not the usual. */
  DAY_BYTES?: string;
  DAY_MESSAGES?: string;
  /** How long a device may be silent before it counts as gone, if not 90. */
  GONE_SECONDS?: string;
  /** How long news for an assistant gathers before it is woken, if not 10. */
  WAKE_SECONDS?: string;
};

/** A setting that counts something: a number, not below nothing. */
export const isCount = (text: string) => text.trim() !== '' && Number(text) >= 0;
/** The number that a setting gives, or `usual`. A mistyped one lifts no limit. */
export const count = (text: string | undefined, usual: number) =>
  text !== undefined && isCount(text) ? Number(text) : usual;

/** A refusal, in the shape that `docs/globe-connect.md` gives it. */
export function refusal(status: number, code: string, message: string, more?: object): Response {
  return Response.json({ code, message, ...more }, { status });
}
