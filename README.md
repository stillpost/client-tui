# Stillpost for iOS

Swift (SwiftUI) client for Stillpost, speaking SPT/1 through the Rust protocol core
(`stillpost/protocol`) over a versioned C ABI. Clean-room against the
specification and its conformance vectors; `stillpost/client-web` remains
the reference implementation until this client reaches parity.

**Status: scaffold.** Implementation begins with the public client move
(roadmap: after Tier 4). The FFI contract is documented once, in the
shared core's `docs/FFI.md`, and shared by every native client.

Platform commitments: keys in the Keychain with Secure Enclave protection where the device offers it, native push, system screenshot policy. No webview, no third-party network calls.
Shared Swift patterns with client-macos, but each repo is self-contained.

Apache-2.0, like the protocol and the web client.
