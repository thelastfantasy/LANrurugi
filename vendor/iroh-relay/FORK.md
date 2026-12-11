# iroh-relay (fork)

Upstream: the crates.io release named in `vendor/patches/iroh-relay/VERSION`. `vendor/iroh-relay/` is generated
from it by `scripts/vendor-forks.sh` (release + `*.patch`, `Cargo.append.toml` + this file); never edit it by hand.

## Diff

- `src/lib.rs` (`0002-allow-deprecated-ring.patch`): `#![allow(deprecated)]`. rustls 0.23.48 deprecates
  `rustls::crypto::ring::default_provider` (no post-quantum key exchange), which this crate uses
  throughout, and any warning fails the workspace's clippy gate.
- `Cargo.toml`: `socket2 = "0.6"` (already in this workspace's lockfile), appended from
  `Cargo.append.toml`.
- `src/client.rs`: `set_bind_device` + `bind_device`, the process-global interface pin.
- `src/client/tls.rs`: `connect_bound` replaces `TcpStream::connect` for the relay's TCP dial. With an
  interface pinned it builds the socket itself, sets `SO_BINDTODEVICE`, connects non-blockingly, and
  waits for writability; with none it is the original `TcpStream::connect`.
- `src/client.rs`: the fork's statics and helpers carry `#[cfg(not(wasm_browser))]`, and the same
  attribute stays on `mod tls;` where upstream had it — the pin is meaningless on wasm and the
  module is only compiled where `TcpStream` exists.
- `src/client/tls.rs`: `EINPROGRESS` comes from `expected_in_progress()` instead of a literal `115`,
  because the value is 36 on the BSDs and macOS.

## Why

022 (review 1.4.2): the relay connection is a long-lived outbound TCP stream; leaving it on the
kernel's routing exposes the physical address even when the QUIC endpoint is pinned.

## Setting it

`lanrurugi-api`'s `share_net::bind` calls `iroh_relay::client::set_bind_device` next to netwatch's.
