# Stillpost TUI

Terminal client for Stillpost, speaking PAMP through the reference
library (`stillpost-client`): real first contact through the key
transparency log, rekeys that heal, two homes, receipts that verify.

Run it with no account and it opens on a welcome screen with three
choices. You can create an account: the recovery phrase is shown once,
with what it means, and you confirm two of its words. You can recover
an account from its phrase. Or you can add this device to an account
you already have, with the pairing code `:pair` shows on the other
device. The flags below skip that screen.

```sh
# First run: the welcome screen.
stillpost-tui

# A new account without the welcome screen. The recovery phrase prints
# once.
stillpost-tui --new alice

# An existing store:
stillpost-tui --store ~/.stillpost-tui

# Recover from a phrase into a fresh store (`-` asks for the phrase
# without echo, keeping it out of your shell history):
stillpost-tui --recover - --store DIR --relay https://home.example
```

Recovering revokes every earlier device of the account and publishes a
new record with a new contact code: the drafts require a restored
device to revoke the one that was lost. The phrase is shown once when
the account is made, and this client never stores, copies or sends it.

## Homes

An account starts with no homes, and none is assumed. Adding one works
the way adding a relay did in SPT clients: `:home add relay.example.org`
looks the home up (https unless the address is local) and shows its
fingerprint; compare it with the operator's before trusting. The client
also checks whether this account is already registered there (its own
record is in that home's transparency log, naming the home), and offers:

- `r`: trust it and register, publishing your record there;
- `t`: trust it only;
- `n`: cancel.

A home already added, or one whose key changed since you trusted it,
is refused. `:homes` lists them, `:home remove ADDRESS` drops one, and
`:publish` re-publishes your record over all of them. Publishing needs
the root key, which exists only in a session started with `--new` or
`--recover`. The first two homes carry the drafts' two-home delivery.

With `--hops https://hop1,https://hop2` every message goes through
those onion hops (onion draft): each hop's signed record is checked at
start, and the home sees the last hop's address, not yours. Onion sends
come back with no receipt, by design; the status line says so.

One account per process. Both homes are polled in the background
(`--poll SECONDS`, default 10) and `r` refreshes immediately, so a
restarted home costs latency, not messages.

## Keys

Both worlds at once: `j`/`k` or the arrows move, `Enter` opens, `i`
writes, `Esc` backs out, `Tab` switches panes, `:` opens the command
line. Commands: `:add` paste a contact code, `:mycode` show this
account's code as Stillcode art, `:names <hex prefix> <name>` name a
peer, `:publish` re-publish the locator, `:report` report the last
message received in the open conversation to the account that sent it,
`:devices` list this account's devices, `:revoke ID [compromised]`
retire a device (or revoke it as compromised: a wipe request and a
rekey of every contact), `:settings` (an overlay; `:canary on|off` is
the shortcut for its canary check), `:view PATH` preview a file (images
inline through the terminal's graphics protocol, a video frame via
ffmpeg, a PDF page via pdftoppm, Markdown styled, code and LaTeX
highlighted), `:profile` (with `name`/`about` metadata, kept locally:
-00 has no profile type to publish), `:recovery` (the phrase in 24 boxes,
or shown again with `c` to copy and `s` to save it encrypted),
`:backup <password> <path>`, `:help`, `:quit`. Tab completes a
command. `q` or Ctrl-C leaves.

The device keys live in the platform credential store (Keychain on
macOS, Credential Manager on Windows, Secret Service on Linux), not in
the store file; `--insecure-storage` keeps them in the file instead.
The Secure Enclave is not used: it cannot hold Ed448, ML-DSA, X448 or
ML-KEM keys. The recovery phrase is never stored anywhere.

In the background the client keeps the account in order. It refills
its one-time keys and rekeys sessions that are due. It vetoes changes
to its record that none of its devices made, and keeps the sync blob
current. It warns when this device's lease is running out. Call offers
are answered with a hangup, because this client has no call engine.

## Another device

On the device you have, type `:pair`. Accepting the new device signs
your device list: with the root key in a session started with
`--recover`, and otherwise with the device you are on, which the
drafts allow for a current device (others verify it through the chain
of device lists back to the last one the root signed). It shows a
secret pairing code. On the new device:

```sh
stillpost-tui --pair <code> --store DIR --new laptop
```

It joins and waits; back on the first device, `:pair accept` adds it.
`:pair accept 30` or `:pair accept all` also sends the new device the
last 30 days, or all, of this device's history, over the two devices'
own session (the default is none, as the drafts say).
The new device opens its own sessions with every contact's devices, so
each device sends on its own keys and every device of yours receives.
What one of your devices sends shows on the others, and in rooms each
device is a member of its own.

## No camera, so: paste

A terminal cannot scan, so contact exchange is the pasted form: `:add`
takes the 128 hex characters of a peer's contact code (whitespace and
`0x` tolerated) or its `stillpost://pair?code=...` URL text. First
contact then runs through the transparency log, exactly as the drafts
specify.

`:mycode` shows this account's code two ways: as Stillcode half-block
art — a peer with a camera photographs the terminal — and as hex for
copying. **Stillcode scanning is the Android client's path**: that is
where a camera exists, and where the symbology's reader earns its
keep; the TUI deliberately stops at paste and art.

## Homes that go quiet

Every poll checks each pinned home's canary and seizure disclosures
(relay draft, "Canary and seizure disclosure"). A home that has never
published a canary is noted; once one has been seen, a canary that goes
missing, falls past the 48-hour deadline, moves backwards or fails to
verify under the pinned key opens a HOME REFUSED notice. That is the
draft's "refuse loudly and migrate": move to another home.

Every thirtieth poll also probes the first home (relay draft,
"Probes"): a deposit under a bogus capability must be refused, and this
account's own record must come back from the transparency log as it was
published. A broken expectation opens the same notice.

## What the bench covers

Everything the library does for one-to-one, wired to keys: setup,
recover, open; two homes; first contact by paste; reply; background
poll and manual refresh; naming peers; locator publishing; backup.
The headless test suite drives the same keymap and view code against
a real relay (`cargo test`): two accounts exchange first contact and
replies end to end, and `TestBackend` paints the exact buffer the
terminal would show.

Apache-2.0, like the protocol.

## Without a home

PAMP also travels without a home:

- **Envelope files.** `:file write PATH TEXT` writes the open
  conversation's next message as a `.pamp` file, with two dummy entries
  that hide how many messages it carries. `:file read PATH` takes what
  a file holds for you and leaves the file where it is.
  `:file first PATH CODE TEXT` writes a first contact as a file.
- **LoRa.** Start with `--lora PORT,FREQ_HZ,SF,BW_HZ[,FRAME]` and an
  RNode modem on that serial port, configured the same way as your
  contact's. `:lora TEXT` sends to the open conversation within the
  duty cycle (`--lora-duty PERCENT`, 1 by default). LoRa carries no
  first contact, so the session has to exist already, and it never
  carries typing or read state.
- **BLE** is in the client library. The terminal gets it once the
  platform Bluetooth adapters land.
