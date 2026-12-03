# Stillpost for Linux (GTK4)

Rust (gtk-rs) — links the protocol core directly as a native crate, no FFI boundary client for Stillpost, speaking SPT/1 through the Rust protocol core
(`stillpost/protocol`) over a versioned C ABI. Clean-room against the
specification and its conformance vectors; `stillpost/client-web` remains
the reference implementation until this client reaches parity.

**Status: scaffold.** Implementation begins with the public client move
(roadmap: after Tier 4). The FFI contract is documented once, in the
shared core's `docs/FFI.md`, and shared by every native client.

Platform commitments: keys via the freedesktop Secret Service (libsecret), native portal integration. No webview, no third-party network calls.


Apache-2.0, like the protocol and the web client.
