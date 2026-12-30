# Use Globe Browser on Linux

## Set up the desktop

Globe uses the system Python at `/usr/bin/python3`, GTK 3, PyGObject with Cairo,
and WebKitGTK 4.1 version 2.40 or newer. On Debian or Ubuntu, install the
optional browser packages in a terminal.

```sh
sudo apt install python3-gi python3-gi-cairo gir1.2-gtk-3.0 gir1.2-webkit2-4.1
```

Start Globe in a graphical session. If your organization disables local
browsing, the browser and visual viewer are unavailable. You can still use
the rest of Globe without these packages.

## Preview a page

1. Open a local chat. Press **Ctrl+Shift+J** to show or hide its browser.
2. Press **Ctrl+L** and enter an HTTP or HTTPS address. For a local server,
   you can enter `localhost:3000`.
3. Use **New tab** or **Ctrl+T** to open another page. Use **Ctrl+W** to
   close the current tab. **Ctrl+F** searches the page.
4. Choose a phone or tablet size to check the layout in portrait or
   landscape. Choose **Fill window** to return to the window size.
5. With the original chat selected, choose the camera button to add the
   visible page to your draft. Check the screenshot for private information
   before sending. Globe removes the query and fragment from the attached
   address. The image can still show sensitive content.

Each chat has a separate temporary browsing session. Tabs in that window
share cookies. Close the window to discard the session. Hiding the window
keeps its tabs open. The helper accepts up to four browser windows and
ten tabs per window. It blocks file URLs, pop-ups, downloads, file pickers,
and device permission requests.

## Share a page with an agent

Opening a page grants no access. To share the active document, choose
**Allow Agent** in the browser and confirm the chat and site. The agent
can inspect page labels, take screenshots, scroll, and change the viewport.
Screenshots can include signed-in content. Only the shared tab appears in
the agent's list.

Choose **Take Control** to stop. Access also ends after five minutes, when
you switch tabs or navigate, or when you hide, minimize, or close the window.
The Linux helper rejects agent requests to run JavaScript, submit forms,
click controls, record video, or navigate the shared page.

## View an HTML reply

1. In the original local chat, press **Ctrl+Alt+V** to open **Visuals**.
2. Choose **Open** to review the reply with scripts disabled. If **Ask in
   side chat** is available, select a passage, then choose that button.
3. To interact with a visual you have reviewed, choose **Run offline**.
   The new window can run embedded scripts. It has no side-chat button or
   connection to the agent's browser tools.

Visuals use a fresh, temporary WebKit context. A
[view-wide content security policy](https://webkitgtk.org/reference/webkit2gtk/stable/property.WebView.default-content-security-policy.html)
and [content filter](https://webkitgtk.org/reference/webkit2gtk/stable/class.UserContentFilterStore.html)
restrict the reply to embedded assets. Use inline CSS, inline SVG, and
data URLs for images or fonts. External requests, files, and new windows
are blocked. Automated HTML previews always run with scripts disabled.

## Check the helper in a development checkout

Run the portable protocol tests with Python 3.9 or newer on Linux or macOS.

```sh
python3 -B -m unittest discover -s linux/browser
```

On Linux, install `xvfb`, `xauth`, and `dbus-x11` alongside the browser
packages. Run the desktop check on its own display.

```sh
dbus-run-session -- xvfb-run -a -s '-screen 0 1600x1050x24' \
	/usr/bin/python3 -B linux/browser/smoke.py .verify/globe/linux-browser
```

The check launches the embedded Python command over pipes, then exercises
GTK controls with a temporary home and a loopback fixture. Inspect the
normal and narrow browser screenshots, the page captures, and the static
and interactive visuals in `.verify/globe/linux-browser`. Xvfb does not
check Wayland decorations or the complete GPUI application.
