# Wire and Data Contracts

This document records Android's ADB wireless pairing/transport formats and the pinned scrcpy-compatible media/control format. Multi-byte integers are shown with their wire byte order; they must not be serialized using host-native layout.

## QR pairing payload

MacMirror produces the Android ADB QR form:

```text
WIFI:T:ADB;S:<service-name>;P:<password>;;
```

- `T:ADB` selects Android's special ADB QR handler; this is not a Wi-Fi network password.
- `S` carries the requested mDNS pairing service instance name, not an SSID. The advertised pairing instance must match this name exactly.
- `P` carries the shared pairing secret. The Android QR handler uses the values to start its pairing service; the Mac connects to the resulting pairing advertisement.
- The QR service name must use Android Studio's `studio-<random-10>` form. MacMirror generates ten alphanumeric characters for that suffix and a twelve-character alphanumeric password. Only characters valid in the ADB QR field grammar may be emitted; no unescaped semicolon is allowed in either value.
- The QR code is rendered with a four-module quiet zone. The QR matrix itself contains only the encoded symbol; quiet-zone modules belong to the renderer.

Android's QR pairing flow requires a system Wireless Debugging QR scanner. Device software that lacks that scanner must use the documented pairing-code flow instead; QR support must be confirmed on the target Android build. See [AOSP's ADB Wi-Fi architecture](https://android.googlesource.com/platform/packages/modules/adb/%2B/refs/tags/android-vts-15.0_r2/docs/dev/adb_wifi.md) and [Android Settings' ADB QR parser](https://android.googlesource.com/platform/packages/apps/Settings/%2B/refs/heads/main/src/com/android/settings/wifi/dpp/AdbQrCode.java).

## mDNS discovery

Browse the following DNS-SD service types on the local link:

| Purpose | DNS-SD type | Selection rule |
| --- | --- | --- |
| Pairing | `_adb-tls-pairing._tcp.local.` | Pair only with the instance named in the current QR payload. |
| Paired connection | `_adb-tls-connect._tcp.local.` | Connect only when the instance/device identity maps to a saved paired identity. |

The SRV record supplies the current TCP port; the target's address records supply candidate IP addresses. Prefer a reachable IPv4 address and retain IPv6 as fallback. Ports are dynamic and must never be assumed constant. DNS-SD records are discovery hints, not authentication: validate the TLS/ADB peer identity before using a connection.

## ADB Wireless Debugging pairing

The pairing stream runs over TLS 1.3. Both sides present certificates; pairing authentication uses the QR `P` password directly as the SPAKE2 secret. Do not append TLS exporter bytes to the SPAKE2 input. The `adb-label` exporter belongs to the separate ADB transport TLS protocol, not the Wireless Debugging pairing exchange.

### Pairing packet header

Each TLS application packet is a 6-byte header followed by exactly `payload_length` bytes:

| Offset | Width | Field | Encoding |
| ---: | ---: | --- | --- |
| 0 | 1 | protocol version | unsigned byte; currently `1` |
| 1 | 1 | packet type | `0` = `SPAKE2_MSG`, `1` = `PEER_INFO` |
| 2 | 4 | payload length | unsigned big-endian 32-bit |

Reject unsupported versions, types, zero-length payloads, truncated packets, and lengths over 16 KiB (Android's current maximum is `2 * 8192`). Exchange one SPAKE2 message in each direction, then one encrypted PeerInfo packet in each direction. Do not add protobuf wire encoding; `pairing.proto` names the enum values, while the TCP pairing header and payloads are the packed format below.

### PeerInfo

The plaintext PeerInfo is exactly 8192 bytes:

| Offset | Width | Field |
| ---: | ---: | --- |
| 0 | 1 | peer-info type: `0` = `ADB_RSA_PUB_KEY`; `1` = `ADB_DEVICE_GUID` |
| 1 | 8191 | type-specific bytes, zero padded; textual values are NUL terminated |

The Mac sends type `0` with the standard Android ADB RSA public-key text (base64-encoded Android `RSAPublicKey` structure, one space, comment, terminating NUL). Android responds with type `1` and its device GUID. Encrypt the entire 8192-byte PeerInfo through the SPAKE2-derived pairing cipher before framing it as `PEER_INFO`; the ciphertext length is the header payload length. Persist the returned device GUID alongside the Mac identity and match it to the connect-service instance name for auto-reconnect across app launches.

Reference implementation: [AOSP pairing connection](https://android.googlesource.com/platform/packages/modules/adb/%2B/refs/heads/main/pairing_connection/pairing_connection.cpp), [PeerInfo definition](https://android.googlesource.com/platform/system/core/%2B/d179cbc/adb/pairing/pairing_connection/include/adb/pairing/pairing_connection.h), and [pairing packet types](https://android.googlesource.com/platform/system/core.git/%2B/979f3d0116ee62b1461c94899ad7d82d2c00cd3e/adb/proto/pairing.proto).

## ADB transport framing

ADB transport messages use a fixed 24-byte header followed by `data_length` bytes. The six fields are unsigned 32-bit little-endian words. `command` is the four ASCII command bytes interpreted as a little-endian integer; `magic` must equal `command XOR 0xffffffff`.

| Offset | Width | Field | Contract |
| ---: | ---: | --- | --- |
| 0 | 4 | command | `CNXN`, `OPEN`, `WRTE`, `OKAY`, `CLSE`, `AUTH`, and when negotiated `STLS` |
| 4 | 4 | `arg0` | Command-specific first argument |
| 8 | 4 | `arg1` | Command-specific second argument |
| 12 | 4 | `data_length` | Payload size in bytes; bounded by negotiated maximum |
| 16 | 4 | `data_check` | ADB payload checksum for the negotiated protocol version |
| 20 | 4 | `magic` | Command XOR `0xffffffff` |
| 24 | variable | payload | Command-specific bytes |

Start with `CNXN` version and maximum payload negotiation. A stream is opened with `OPEN(local_id, 0, service)` and becomes writable only after matching `OKAY` flow-control acknowledgements; send no more than one unacknowledged `WRTE` per stream. `CLSE` closes a stream. IDs are nonzero and local/remote IDs are interpreted from the sender's perspective. Reject malformed headers, mismatched magic, impossible lengths, bad checksums, or unknown commands by closing the transport. Follow the exact version negotiated with the Android peer; do not assume `A_SYNC` is a file-transfer command.

ADB-over-TLS has a TLS 1.3 upgrade/authentication handshake in addition to the 24-byte ADB message framing. The implementation must follow the Android `STLS` version supported by the paired device and bind the TLS certificate to the identity accepted during pairing. Do not send cleartext shell or file-transfer data after the TLS transition.

### SYNC service

File transfer is the `sync:` ADB service opened as a stream. Inside that stream, each request begins with a four-byte ASCII ID and a little-endian 32-bit length/value. For push, `SEND` carries a NUL-terminated `path,mode` value, `DATA` carries a chunk length and bytes, and `DONE` carries the modification time; the device returns `OKAY` or `FAIL` with a length-delimited response. `A_SYNC` in the transport command set is obsolete internal bridge synchronization and is not the SYNC file-transfer protocol.

## Video stream

The remote capture server must be pinned to an exact scrcpy-compatible server release; the server version string and source checksum belong in `assets/README.md`. The following stream contract is the upstream scrcpy v4.0 format and may only be used with a matching server:

1. A forward tunnel begins with a one-byte connection marker, then device metadata (length-prefixed UTF-8 device name).
2. The video socket starts with a four-byte big-endian codec identifier (`h264` = `0x68323634`; `h265` = `0x68323635`).
3. A 12-byte video session record precedes frames for each capture/rotation session: one flags byte with MSB set, three zero padding bytes, then 32-bit big-endian width and height.
4. Each frame has a 12-byte header followed by exactly the declared packet size. The first eight bytes are big-endian `pts_and_flags`: bit 63 marks a config packet, bit 62 a key frame, and the low 62 bits are PTS in microseconds. The final four header bytes are a big-endian payload byte count.
5. The payload is the encoder's Annex-B H.264 or HEVC access unit. The client extracts parameter sets and converts NAL boundaries to four-byte big-endian lengths before constructing AVCC/HVCC CoreMedia samples.

The receiver must enforce a configured maximum frame size before allocation, retain parameter sets by codec/session, and discard invalid/truncated frames. Any change in codec or display dimensions starts a fresh format description and decoder session.

## Input and control stream

The control channel is the scrcpy server control protocol, not an ADB standard packet. All multi-byte control fields are big-endian. The first byte is the message type. The minimum messages needed for this app are:

| Type | Message | Payload after type |
| ---: | --- | --- |
| `0` | inject keycode | action `u8`, Android keycode `u32`, repeat `u32`, metastate `u32` (total 14 bytes including type) |
| `1` | inject UTF-8 text | byte length `u32`, then non-NUL-terminated UTF-8 bytes |
| `2` | inject touch | action `u8`, pointer ID `u64`, x `u32`, y `u32`, screen width `u16`, screen height `u16`, pressure unsigned 16-bit fixed point, action button `u32`, buttons `u32` (32 bytes total) |
| `3` | inject scroll | x `u32`, y `u32`, screen width `u16`, screen height `u16`, horizontal and vertical signed 16-bit fixed-point scroll values, buttons `u32` (21 bytes total) |
| `4` | back or screen-on | action `u8` |
| `9` | set clipboard | sequence `u64`, paste flag `u8`, byte length `u32`, UTF-8 bytes |

Pointer coordinates are absolute display pixels after removing Mac-side letterboxing and applying the current orientation. Touch action values, Android keycodes, button masks, fixed-point scaling, and message versions must match the pinned scrcpy release. Keep video and control on separate ADB streams so video backpressure cannot delay input. The scrcpy project documents the stream layout in its [development protocol notes](https://github.com/Genymobile/scrcpy/blob/master/doc/develop.md) and implements the binary serializer in [control_msg.c](https://github.com/Genymobile/scrcpy/blob/master/app/src/control_msg.c).

## Compatibility and versioning rule

ADB pairing and transport contracts come from Android Open Source Project sources. Media and control packets come from the exact scrcpy release embedded by this project. Updating either upstream dependency requires updating its pinned version/checksum, these contracts, and the corresponding protocol tests in the same change. The UI must fail closed on unknown protocol versions or unsupported codec metadata.
