# Third-party code

The phone app holds no code copied from [T3 Code](https://github.com/pingdotgg/t3code). It rewrites some of its rules in a small form, from commit `df9299278d236d51c2e900a0e8da0ce95351ab03`, under the MIT license below.

| Here | T3 Code source | What was taken |
|---|---|---|
| `src/connection.ts` | `packages/client-runtime/src/connection/supervisor.ts` | One owner of every retry, the backoff and its reset, the limits to open and to answer a probe |
| `src/connection.ts` | `apps/mobile/src/connection/app-state-wakeups.ts` | What a return from the background does |
| `src/connection.ts`, `src/client.ts`, `src/storage.ts` | `docs/internals/09_connection-runtime.md` | No reliance on timers in the background, probing before replacing, saving a thread and its cursor together |

The arrangement of the screens follows T3 Code's phone app: the tab bar with a separate button for a new thread, the groups in the list, the one-line composer, and the sheet with agents beside their models. The code for it was written here.

## Icons and logos

- The icons are Ionicons, from `@expo/vector-icons`, under the MIT license. The three in `assets/tabs/` are pictures of them for Android's tab bar.
- `assets/providers/claude.png` and `assets/providers/chatgpt.png` are pictures of the files in [`assets/providers/`](../assets/providers/README.md), in the colors the desktop app draws them. The same trademark note applies to them.

## T3 Code's license

```text
MIT License

Copyright (c) 2026 T3 Tools Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
