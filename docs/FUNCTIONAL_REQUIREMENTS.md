# Functional Requirements

## Session state machine

```text
Idle (QR Display)
  └─ pairing service discovered → Pairing (mDNS + SPAKE2)
       ├─ authenticated pairing complete → Connecting (ADB-over-TLS)
       ├─ invalid PIN / authentication failure → Idle (QR Display)
       └─ cancel / timeout → Idle (QR Display)
            Connecting (ADB-over-TLS)
              ├─ transport authenticated → Deploying Ephemeral Server
              ├─ transport failure → Reconnecting / Cleanup
              └─ cancel → Reconnecting / Cleanup
                   Deploying Ephemeral Server
                     ├─ transfer and launch succeed → Streaming (Video + Input + Audio)
                     └─ failure → Reconnecting / Cleanup
                          Streaming (Video + Input + Audio)
                            ├─ transient network loss → Reconnecting / Cleanup
                            ├─ device disconnect / user stop → Reconnecting / Cleanup
                            └─ app exit → Reconnecting / Cleanup
                                 Reconnecting / Cleanup
                                   ├─ known device returns → Connecting (ADB-over-TLS)
                                   └─ cleanup complete / retry exhausted → Idle (QR Display)
```

## State behavior

### Idle (QR Display)

- Generate a fresh Android-compatible `studio-<random-10>` service name and a high-entropy QR pairing password.
- Render a sharp monochrome QR code containing the Android Wireless Debugging pairing payload, with a valid quiet zone.
- Browse local network ADB connection services for a previously paired device. A discovered trusted device may skip QR pairing and enter Connecting.
- Show concise status without exposing private key material.

### Pairing (mDNS + SPAKE2)

- Browse `_adb-tls-pairing._tcp.local.` and accept only the service instance associated with the current QR session.
- Use the QR password directly as the SPAKE2 secret; do not mix in TLS exporter bytes.
- Reject malformed, mismatched, or unauthenticated peers. Never persist the session PIN.
- On success, persist the returned device GUID with the local identity, match it to connect-service advertisements after app restart, and proceed to Connecting.
- On timeout or failure, close the pairing socket, discard transient secrets, and present a recoverable error with the QR screen available again.

### Connecting (ADB-over-TLS)

- Connect only to an authenticated, previously paired peer discovered on the local network.
- Establish the ADB transport and expose shell and file-transfer streams required by the session.
- Report connection progress; on transport loss, close stale streams before retrying discovery.

### Deploying Ephemeral Server

- Transfer the embedded capture server to `/data/local/tmp` using the authenticated ADB connection.
- Launch it for the current session and establish separate video and control channels; audio is optional.
- Confirm that the server starts and reports compatible display and codec metadata before entering Streaming.
- Remove the temporary server artifact after a failed launch or deployment.

### Streaming (Video + Input + Audio)

- Decode and display supported H.264 or HEVC video through macOS hardware decode paths when available.
- Keep input responsive by sending control events independently of video payloads.
- Map pointer, scroll, and keyboard actions to the active Android display orientation and dimensions.
- Enable audio only when both endpoints and the transport support it; otherwise continue video and input without audio.
- Reflect rotation and supported resolution changes in the displayed viewport.

### Reconnecting / Cleanup

- Stop accepting input for a stale session, close transports, and flush queued or stale video frames.
- Best-effort stop the remote capture process and remove `/data/local/tmp/macmirror-server.jar`.
- Discard transient session credentials and rediscover the trusted device on the local network.
- Retry with bounded backoff while the session remains recoverable. Return to Idle after explicit stop, cleanup completion, or exhausted retries.
- Ensure app shutdown triggers the same best-effort cleanup path.

## Cross-state requirements

- No state requires cloud signaling, relay infrastructure, or an Internet connection.
- No permanent Android application installation is performed.
- Errors must identify the failed stage in plain language and allow retry without restarting the Mac app.
- Pairing secrets and device identity must not be written to logs.
- Normal disconnect, failed deployment, and app exit must all trigger temporary-server cleanup.

## Acceptance checks

- A new device can move from QR display through pairing, connection, deployment, and first frame without manual terminal commands.
- A previously paired device can reconnect from local mDNS discovery without scanning again.
- Pairing timeout, invalid PIN, Wi-Fi interruption, unsupported video, user stop, and app exit each land in a recoverable state and trigger cleanup where a remote session existed.
- The app continues streaming video and input if optional audio negotiation fails.
