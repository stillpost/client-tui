# Stillpost for Linux (Iced)

Rust (Iced) client for Stillpost — like client-linux-gtk4, it links the
protocol core directly as a native crate: no FFI boundary, one language
from the keys to the pixels. Clean-room against the specification and its
conformance vectors; `stillpost/client-web` remains the reference
implementation until this client reaches parity.

**Status: scaffold.** Implementation begins with the public client move
(roadmap: after Tier 4). Iced's retained model and pure-Rust stack make
this the most portable of the Linux clients (X11, Wayland, and macOS
builds from the same code, if ever wanted).

Platform commitments: keys via the freedesktop Secret Service (libsecret
through the `secret-service` crates), native portal integration for
screenshots and notifications. No third-party network calls.

Apache-2.0, like the protocol and the web client.
