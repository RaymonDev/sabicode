# xattr 0.2.3 (patched)

Unmodified copy of [xattr 0.2.3](https://crates.io/crates/xattr/0.2.3) (MIT / Apache-2.0, see the
license files), used through `[patch.crates-io]` in the workspace `Cargo.toml`.

It reaches SabiCode through GPUI (`gpui_http_client` → `zed-async-tar` → `xattr 0.2`). Current `libc`
releases no longer define `ENOATTR` on Linux, so the published crate fails to build there. The only change
is in `src/sys/mod.rs`: on Linux and Android `ENOATTR` is `libc::ENODATA`, which is what the kernel
returns for a missing extended attribute. Remove this copy once GPUI depends on a newer `xattr`.
