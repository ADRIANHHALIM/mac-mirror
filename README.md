# MacMirror

MacMirror is an Apple Silicon macOS prototype for Android Wireless Debugging
pairing and low-latency screen mirroring. It uses a native Rust/AppKit window,
local Bonjour discovery, an embedded temporary scrcpy-compatible capture
server, and Apple's CoreMedia/AVFoundation decoding path. It does not bundle
an `adb` executable, install an Android APK, or use cloud services.

## Build

Requirements: macOS on Apple Silicon, Rust/Cargo, Xcode Command Line Tools,
`codesign`, and `otool`.

```sh
./bundle.sh
open target/release/MacMirror.app
```

`bundle.sh` builds and ad-hoc signs the app. It rejects bundles over 7 MiB and
linked libraries outside `/System/Library/` or `/usr/lib/`. See
[`docs/SIZE_AUDIT.md`](docs/SIZE_AUDIT.md) for the last measured build.

## Pairing on a local network

1. Connect the Mac and Android device to the same Wi-Fi network. Disable AP
   isolation if the access point blocks device-to-device traffic.
2. On Android, open **Developer options → Wireless debugging** and enable it.
3. Launch MacMirror and scan its QR code from the Wireless debugging pairing
   flow. Android may ask you to allow local network access on the Mac the first
   time the app browses Bonjour services; approve it in macOS Privacy & Security.
4. Keep the Wireless debugging screen open while the pairing service is
   advertised.

Pairing uses the QR session PIN and local mDNS service discovery. A successful
pairing stores a local device identity in
`~/Library/Application Support/MacMirror/`. The scrcpy server artifact is
embedded in the Mac app and is intended to be copied to
`/data/local/tmp/macmirror-server.jar` only for a live session, then removed.
No permanent Android app is installed.

## Input and clipboard

The input packet encoders support touch, trackpad scroll, keyboard text and
key events, and these Mac shortcuts:

- `⌘C`, `⌘X`, `⌘A`: Android copy, cut, and select all
- `⌘V`: send the current Mac text clipboard to Android and paste
- `Esc` or `⌘[`: Android Back
- `⌘H`: Android Home
- `⌘⇧O`: toggle the Android screen while mirroring

Android clipboard updates can be written to the Mac pasteboard. macOS does not
send apps a push event for arbitrary clipboard changes made by other apps, so
Mac-to-Android clipboard transfer is read when `⌘V` is pressed rather than
watched in the background.

## Current implementation status

This repository contains the QR UI, local discovery, TLS 1.3/SPAKE2 pairing
primitives, ADB framing/SYNC code, scrcpy deployment/session helpers, video
demux and Apple hardware-decoder components, input/clipboard packet handling,
optional PCM audio primitives, and reconnect policy. These pieces are still a
prototype: the running app does not yet complete the ADB TLS connect handshake
or wire the transport/session workers into live video and input. Therefore a
successful QR pairing currently does not guarantee a mirrored screen. The
60–120 FPS and sub-50 ms latency goals have not been measured on a device.

## Troubleshooting

- If Android does not advertise the pairing service, confirm Wireless
  debugging is enabled and both devices are on the same non-isolated Wi-Fi.
- Allow MacMirror under **System Settings → Privacy & Security → Local Network**.
- VPNs, guest Wi-Fi, and router AP/client isolation can block mDNS or direct
  peer traffic; try a trusted network or USB fallback when implemented.
- Pairing codes expire with the displayed session. Relaunch MacMirror to get a
  fresh QR code and PIN.
- To inspect the current binary size and linked frameworks, run `./bundle.sh`.
