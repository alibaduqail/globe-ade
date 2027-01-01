# Simlock device pools

The Devices panel can lease a phone or tablet from a [Simlock](https://incubator.callstack.com/simlock/) gateway you run, show its screen live, and send it taps and typing. This works on macOS and Linux. Globe does not run a gateway and does not install `agent-device` or `ffmpeg`.

## Set up

1. Run a Simlock gateway and make an agent token for this computer, as Simlock's documentation describes.
2. Install `agent-device` so that your shell can find it.
3. Export the variables Simlock tells its clients to set, then restart Globe.

```sh
export AGENT_DEVICE_DAEMON_BASE_URL=https://your-gateway.example/v1/agent-device
export AGENT_DEVICE_DAEMON_AUTH_TOKEN=your-agent-token
```

The address must use HTTPS unless the gateway is on this computer.

To watch a screen live, the gateway and the lease's worker need `capabilities.stream.enabled`. Taps and typing need `capabilities.input.enabled`. Both are off until the pool's operator turns them on. Simlock sends most screens as H.264, which Globe shows only when your shell can find `ffmpeg`. Globe draws an MJPEG screen without it.

## Use

Open Devices from a local chat and press **Find pool devices**. Globe asks the gateway for its catalog and its enrolled phones. Nothing is asked before you press.

- **Lease** checks that the pool still offers that device, then opens it with `agent-device`. A busy pool can make you wait for a few minutes. Globe holds at most two devices.
- **Watch live** shows the device's screen and connects its input. Click on the screen to tap, and drag to swipe. **Home**, **Recents** and, on Android, **Back** press the device's buttons. **Type on device** types the text field's contents as a US keyboard would, and **Enter** and **Delete** press those keys. After you click the screen, your keyboard types on the device too. See [Touch and keys](#touch-and-keys).
- **Screenshot** takes one picture. You can add it to the draft of the chat you opened Devices from.
- **Return to pool** ends the lease. Simlock wipes a virtual device. A physical phone keeps its accounts, files and settings for whoever leases it next.

A lease stays when you close the panel. Globe renews it every two minutes and returns it after an hour, or when you quit. If Globe crashes or can't reach the gateway, Simlock ends the lease when it expires.

Globe only returns devices that it leased since it started. It has no control that shuts down or changes anyone else's lease.

## Watching

Globe watches one device at a time, and only after you press **Watch live**. The watch ends when you press **Stop watching**, watch another device, return the device, close Devices, or quit. It also ends when Simlock ends the lease, when the gateway refuses the token, or when screenshots fail. Ending a watch stops its processes and disconnects its input at once, so a tap or key that was still on its way goes nowhere. Only a key still held down on the device is lifted first.

The watch also ends when the gateway no longer knows the lease. Globe then forgets the lease, as it does when a renewal finds it gone.

When the pool can't send video, the watch says why and shows a screenshot every few seconds instead:

- The pool or the lease's worker doesn't stream screens.
- The screen is H.264 and `ffmpeg` is missing or stops decoding. Globe switches to screenshots even if the device is idle. Taps and typing still work when the input connection is available.
- The stream stopped. Press **Watch live** again to retry.

Globe reads the stream's format from its `simlock-stream-codec` header, or from its content type when that header is missing.

When the device takes no input, the watch still shows its screen and says why. A physical iPhone takes no input through Simlock. Input can also be off at the lease's worker, or refused to a token that may only watch. If the gateway refuses the token itself, the watch ends.

Input works once the gateway admits it, whether or not the gateway has described the screen yet.

## Touch and keys

A press on the screen is a touch at that point of the device's screen. A drag keeps going when the pointer leaves the screen. It stays on the screen's edge and ends where you release the button, wherever that is in the window.

After you click the screen, it shows a ring and your keyboard types on the device. Letters, digits, the symbols of a US keyboard, Space, Enter, Escape, Tab, Backspace, forward Delete and the arrow keys go to the device as they are pressed and released, and a held key repeats. Shift, Control and Option or Alt go down and up with yours. Keys you press with Command, Super or Fn stay with Globe and your system, Globe's own shortcuts keep working, and function keys go nowhere. An Android device ignores forward Delete. Escape goes to the device, so it doesn't close Devices while the screen has the keyboard.

Click outside the screen, switch to another window, or end the watch, and Globe lifts every key it still holds down on the device. Switching windows also ends a touch that is still going.

Typing in the text field sends key presses, so it types only letters, digits, spaces and the symbols on a US keyboard, up to 256 at once. Use test text only.

Simlock always reports an iOS simulator as upright, even after it turns, and keeps taps in that upright frame. Globe shows such a screen as the device sends it, and a tap lands where you see it. A gateway that reports a sideways or upside-down iPhone with an upright picture gets the picture turned for you, and taps mapped back, as T3 Code does.

## The token

Globe reads the token from your shell's variables when you press **Find pool devices**. It keeps it in memory and saves it nowhere. It passes the token to `curl` on standard input, to `agent-device` in its environment, and to the input socket in a request header, never on a command line. `ffmpeg` never sees it. This panel gives agents neither the token nor the lease. Agents you start inherit your shell's variables as usual, so an agent can use them on its own if your shell exports them.

Each lease has a folder for `agent-device`'s state that only you can read. Globe removes it when the lease ends. `agent-device` may write connection details there, and a crash can leave the folder in the system's temporary directory.

## Not supported

- Rotating a leased device, or changing its settings, from the panel.
- Opening a leased device for an agent through Globe's device approvals.
- Saving a gateway in Globe's settings.
