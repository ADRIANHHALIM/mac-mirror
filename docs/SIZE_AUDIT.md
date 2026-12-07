# Release size audit

The release bundle is checked by `bundle.sh` after signing. The script fails
when `MacMirror.app` exceeds 7 MiB (7168 KiB) or when `otool -L` reports a
linked library outside `/System/Library/` and `/usr/lib/`.

Audit on 2026-12-07 (Apple Silicon arm64):

- Bundle: 2064 KiB (`du -sk`, displayed as 2.0 MiB by `du -sh`)
- Executable: Mach-O 64-bit arm64
- Linked dependencies: Apple system frameworks and system libraries only
- Bundled dynamic libraries: none
- Embedded capture server JAR: 733,930 bytes

The bundle is below the 7 MiB ceiling. Re-run `./bundle.sh` after changing
dependencies or release settings to refresh this audit and enforce the limits.
