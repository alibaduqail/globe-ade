// The list code lives in the phone app. In tests it takes its libraries from
// here too, so the relay is checked without the app's dependencies.

import { registerHooks } from 'node:module';

registerHooks({
  resolve: (specifier, context, next) =>
    next(
      specifier,
      specifier.startsWith('@noble/') ? { ...context, parentURL: import.meta.url } : context,
    ),
});
