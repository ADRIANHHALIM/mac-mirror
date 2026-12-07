# Embedded Android capture server

`mirror-server.jar` is the official `scrcpy-server` artifact from Genymobile
scrcpy v5.0.1. It is an executable JAR and is pushed only to
`/data/local/tmp/macmirror-server.jar` during an active session, then removed
with `adb::deploy::cleanup_server` before the ADB connection closes.

- Upstream artifact: <https://github.com/Genymobile/scrcpy/releases/download/v5.0.1/scrcpy-server-v5.0.1>
- Upstream SHA-256: `764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536`
- Local SHA-256: `764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536`
- Artifact size: 733,930 bytes

The checksum is pinned in Genymobile's official [`install_release.sh`](https://github.com/Genymobile/scrcpy/blob/master/install_release.sh).
