# Stillpost for macOS

Native macOS client for Stillpost — Swift (SwiftUI, AppKit where it
matters), speaking SPT/1 through the Rust protocol core (`stillpost/protocol`)
over a versioned C ABI. Clean-room against the specification and its
conformance vectors; the web client (`stillpost/client-web`) remains the
reference implementation until this one reaches parity.

**Status: scaffold.** Implementation begins with the public client move
(roadmap: after Tier 4). The FFI contract it codes against is documented
once, in the shared core's `docs/FFI.md`, and shared by every native
client.

Platform commitments: keys in the Keychain (Secure Enclave-backed where
available), native notifications, capture protection, certificate pinning
from the first build. No webview, no third-party network calls.

Apache-2.0, like the protocol and the web client.
