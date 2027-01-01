# Simlock device pools

The Devices panel can lease a phone or tablet from a [Simlock](https://incubator.callstack.com/simlock/) gateway you run. This works on macOS and Linux. Globe does not run a gateway and does not install `agent-device`.

## Set up

1. Run a Simlock gateway and make an agent token for this computer, as Simlock's documentation describes.
2. Install `agent-device` so that your shell can find it.
3. Export the variables Simlock tells its clients to set, then restart Globe.

```sh
export AGENT_DEVICE_DAEMON_BASE_URL=https://your-gateway.example/v1/agent-device
export AGENT_DEVICE_DAEMON_AUTH_TOKEN=your-agent-token
```

The address must use HTTPS unless the gateway is on this computer.

## Use

Open Devices from a local chat and press **Find pool devices**. Globe asks the gateway for its catalog and its enrolled phones. Nothing is asked before you press.

- **Lease** checks that the pool still offers that device, then opens it with `agent-device`. A busy pool can make you wait for a few minutes. Globe holds at most two devices.
- **Screenshot** takes one picture. You can add it to the draft of the chat you opened Devices from.
- **Return to pool** ends the lease. Simlock wipes a virtual device. A physical phone keeps its accounts, files and settings for whoever leases it next.

A lease stays when you close the panel. Globe renews it every two minutes and returns it after an hour, or when you quit. If Globe crashes or can't reach the gateway, Simlock ends the lease when it expires.

Globe only returns devices that it leased since it started. It has no control that shuts down or changes anyone else's lease.

## The token

Globe reads the token from your shell's variables when you press **Find pool devices**. It keeps it in memory and saves it nowhere. It passes the token to `curl` on standard input and to `agent-device` in its environment, never on a command line. This panel gives agents neither the token nor the lease. Agents you start inherit your shell's variables as usual, so an agent can use them on its own if your shell exports them.

Each lease has a folder for `agent-device`'s state that only you can read. Globe removes it when the lease ends. `agent-device` may write connection details there, and a crash can leave the folder in the system's temporary directory.

## Not supported

- Live video, taps and typing on a leased device.
- Opening a leased device for an agent through Globe's device approvals.
- Saving a gateway in Globe's settings.
