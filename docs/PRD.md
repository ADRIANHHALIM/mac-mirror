# MacMirror Product Requirements

## Product

MacMirror is a native Apple Silicon macOS utility for viewing and controlling an Android device over a shared local Wi-Fi network. Pairing starts from a QR code shown by MacMirror and scanned through Android Wireless Debugging. The Mac pushes a temporary capture server to the device only while a session is active; no APK is installed and no external relay or signaling service is used.

## Target users

- Android users who want a responsive desktop mirror without installing a permanent phone app.
- Developers and support staff who need to inspect and control a device from a Mac.
- Users on a trusted local network who want a direct, private connection.

## Product goals

- Present a simple QR pairing window on launch and move into mirroring after pairing.
- Deliver responsive video and mouse, trackpad, and keyboard control over a local connection.
- Prefer hardware video encode/decode and keep idle CPU use near zero.
- Keep the distributed `.app` within the strict 5–7 MB target, with 7 MB as the hard ceiling.
- Require 0 MB of permanent Android installation; deploy only an ephemeral server during a session and remove it on disconnect.
- Keep all discovery, pairing, streaming, and control peer-to-peer over local Wi-Fi, with local USB as a fallback where implemented.

## Hard constraints

| Area | Requirement |
| --- | --- |
| Platform | Native macOS, Apple Silicon (`arm64`) |
| Implementation | Rust with native macOS frameworks; no Electron, WebView, Tauri, web framework, bundled FFmpeg, or bundled `adb` executable |
| App size | Target 5–7 MB; never exceed 7 MB for the final `.app` |
| Network | Local peer-to-peer only; no cloud signaling, relay, or external server |
| Android install | No permanent APK or application install |
| Video | 60–120 FPS target, subject to device, codec, and network capability |
| Latency | Low-latency interaction and video are product goals; measured latency must be reported by device/network conditions |
| Privacy | Pairing credentials and local identity stay on the Mac; temporary device artifacts are cleaned up |
| Visual design | Flat monochrome native UI, white/dark canvas, sharp Retina QR, minimal status text |

## Non-goals

- Internet-based remote access or cloud relay.
- A permanent Android companion application or APK workflow.
- Supporting Intel Macs in the initial release.
- Audio forwarding as a requirement for the first usable release.
- Recording, transcoding, or editing mirrored video.
- Guaranteed 120 FPS on devices or networks that cannot sustain it.

## Success metrics

- Final signed `.app` bundle is at most 7 MB and reports its exact size in release verification.
- Pairing succeeds from Android Wireless Debugging on a shared Wi-Fi network without installing an APK.
- Time from successful pairing to first displayed frame is measured and reported; target is under 3 seconds on supported hardware and a healthy local network.
- Sustained 60 FPS is achieved where the Android encoder, Mac decoder, and network support it; 120 FPS is an aspirational capability target.
- Input-to-visible-response latency is measured on representative devices; target is under 50 ms on a healthy local network.
- Idle CPU usage is near zero while waiting at the pairing screen, and temporary Android files are removed after normal disconnect and app shutdown.
- No application traffic is required to leave the local network during pairing or streaming.

## Release acceptance

The initial release is acceptable when QR pairing, local discovery, secure connection, temporary server deployment and cleanup, video display, and basic input are documented and verified on Apple Silicon. Unsupported Android capabilities must fail clearly and return the app to a recoverable pairing state.
