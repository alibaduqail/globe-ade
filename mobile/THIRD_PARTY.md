# Third-party code

The phone app holds no code copied from [T3 Code](https://github.com/pingdotgg/t3code). It rewrites some of its rules in a small form, from commit `df9299278d236d51c2e900a0e8da0ce95351ab03`, under the MIT license below.

| Here | T3 Code source | What was taken |
|---|---|---|
| `src/link.ts` | `packages/client-runtime/src/connection/supervisor.ts` | One owner of every retry, the backoff and its reset, the limits to open and to answer a probe |
| `src/link.ts` | `apps/mobile/src/connection/app-state-wakeups.ts` | What a return from the background does |
| `src/link.ts`, `src/client.ts`, `src/storage.ts` | `docs/internals/09_connection-runtime.md` | No reliance on timers in the background, probing before replacing, saving a thread and its cursor together |

The arrangement of the screens follows T3 Code's phone app: the tab bar with a separate button for a new thread, the groups in the list, the one-line composer, and the sheet with agents beside their models. The code for it was written here.

## Icons and logos

- The icons are Ionicons, from `@expo/vector-icons`, under the MIT license. The three in `assets/tabs/` are pictures of them for Android's tab bar.
- `assets/providers/claude.png` and `assets/providers/chatgpt.png` are pictures of the files in [`assets/providers/`](../assets/providers/README.md), in the colors the desktop app draws them. The same trademark note applies to them.

## Interactive apps

The direct project view uses [React Native WebView](https://github.com/react-native-webview/react-native-webview) under its [MIT license](https://github.com/react-native-webview/react-native-webview/blob/master/LICENSE). Copyright (c) 2015-present, Facebook, Inc.

The MCP app handshake and the isolated document relay follow the interfaces in [T3 Code's client runtime](https://github.com/pingdotgg/t3code/tree/ccb36da29a00c5a8ae1b4bf7355655cd8b016ee3/packages/client-runtime/src/mcpApps) and its mobile app. Globe implements the protocol locally.

## SQLCipher

[SQLCipher](https://www.zetetic.net/sqlcipher/) seals the database of the app. It comes with `expo-sqlite` and is built into the native app. On Android it uses OpenSSL, under the Apache License 2.0. A copy of the app has to show this notice:

```text
Copyright (c) 2008-2024, ZETETIC LLC
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:
    * Redistributions of source code must retain the above copyright
      notice, this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above copyright
      notice, this list of conditions and the following disclaimer in the
      documentation and/or other materials provided with the distribution.
    * Neither the name of the ZETETIC LLC nor the
      names of its contributors may be used to endorse or promote products
      derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY ZETETIC LLC ''AS IS'' AND ANY
EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL ZETETIC LLC BE LIABLE FOR ANY
DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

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
