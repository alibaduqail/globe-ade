# Use your own web frontend

Browser links from **Settings → Local server** normally open app.t3.codes. You can serve your own build instead, such as a changed copy of Globe's [web folder](../web/). The desktop window stays the same. Only the page that a paired browser opens changes.

> **Only use code you trust.** The page gets all the access you allow for the server. It can read conversations and, if you allow them, direct agents, edit files and run commands. It can also send what it reads elsewhere. Your agreement covers later changes to the folder, including those made by agents and other contributors.

## Choose a build

1. Open the project and choose **Settings → Local server**. Stop the server if it is on.
2. Under **Web frontend**, select **Choose build folder…**. Pick the folder that contains `index.html` and an `assets` folder.
3. Check the full path and the warning. Select **Trust and use**.
4. Turn on only the access the page needs, then select **Start server**.
5. Select **Open in browser**. Globe creates a one-use pairing link and opens it in your default browser.

**Pair web** and **Read-only guest link** copy links to the same frontend. A guest can read conversations for 15 minutes and do nothing else.

Trusting a folder does not turn on any access. Globe remembers the choice for this project until you close the window, and does not save it. Each server start still needs your click.

## Switch back

Stop the server and select **Use app.t3.codes** under **Web frontend**. Stopping the server disconnects every paired browser. This works even if the custom page is blank or broken, because the setting is in the desktop app.

## See your changes

Globe reads files from the folder on each request. After you edit a file in place, reload the browser page.

Globe picks up a rebuilt `assets` folder on the next request, including when Vite replaces it. Replacing the entire build root requires you to stop the server and choose the folder again.

## Prepare the folder

- Put `index.html` at the root. Put scripts, styles, fonts and images in `assets`.
- Use asset addresses that start at the root, such as `/assets/app.js`.
- Connect to the address the page came from. Don't build in another server's address.
- Handle `/pair#token=…` the way Globe's [web client](../web/assets/session.mjs) does. Remove the code from the address and exchange it with the same host.
- Keep secrets out of the folder. Anyone who can reach the server can load the page and its assets before pairing.
- Keep the folder separate from Globe's own data folder. Globe refuses to serve one that contains the other.

A custom frontend can't edit issues. Turn off **Edit project issues** before you trust a folder.

## Development servers

Globe does not accept a development server address, such as `http://localhost:5173`. Pairing and the session cookie only work on the address that Globe serves. Supporting another address would mean sending a pairing code to it and relaxing the origin checks. Build to a folder instead.

## Use the command line

`globe serve --web-dist DIR` serves a folder in the same way. See [the web guide](web.md) for the flags.

```sh
globe serve --project "/absolute/path/to/your/project" --web-dist "/absolute/path/to/build" --web-pair
```
