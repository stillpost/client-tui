# Stillpost TUI

Terminal client for Stillpost — Rust (ratatui) linking the protocol core
directly as a native crate: no FFI boundary, one language from the keys to
the cells. For people who live in tmux: full letters, attachments (saved
to disk), groups, and calls-free but everything asynchronous intact.

Clean-room against the specification and its conformance vectors in
`stillpost/protocol`. **Status: scaffold** — implementation begins with
the public client move (roadmap: after Tier 4).

Platform commitments: keys via the freedesktop Secret Service on Linux,
the system keychain on macOS; no third-party network calls; runs happily
over SSH, which is rather the point.

Apache-2.0, like the protocol and the web client.
