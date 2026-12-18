//! Updating this client from a signed release, and carrying the session
//! across the restart.
//!
//! **The release** is a GitHub Release of `stillpost/client-tui`: raw
//! `stillpost-tui-<target>` binaries, each with a cosign bundle. The
//! check (on start and `:update check`) reads the latest release and
//! compares its tag with this binary's version; `:update` applies it only
//! after the signature verifies.
//!
//! **The signature** is cosign keyless: the artifact's certificate comes
//! from Fulcio for the release workflow's GitHub OIDC identity, and the
//! signature is logged in Rekor. Verification (`cosign verify-blob`)
//! pins the OIDC issuer and the workflow identity, so a release built by
//! anything else is refused. Without cosign installed nothing is applied:
//! unverified is never an option.
//!
//! **The handoff.** Restarting loses Rust memory, and this session may
//! hold the root key and the recovery phrase. They are written to a pipe,
//! never to disk: the new binary inherits the read end on fd 3
//! (`PAMP_HANDOFF_FD`), reads it at startup and closes it. A pipe cannot
//! outlive the processes, which is the bound a Keychain entry with a TTL
//! cannot give (and the devices draft forbids storing the phrase in a
//! keychain on the user's behalf). The parent spawns the child with
//! `PAMP_HANDOFF_READY_FD`, waits for its ready byte and only then
//! exits, so a child that fails leaves the old session running.
//!
//! **The screen** comes back whole: `session.json` (no secrets) keeps the
//! account, the open conversation, the selection and the logs across the
//! restart.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The repository releases come from.
pub const REPO: &str = "stillpost/client-tui";
/// The latest release, as the GitHub API serves it.
pub const LATEST_URL: &str = "https://api.github.com/repos/stillpost/client-tui/releases/latest";
/// The release workflow's identity, pinned for cosign.
pub const OIDC_ISSUER: &str = "https://token.actions.githubusercontent.com";
pub const CERT_IDENTITY: &str =
    "https://github.com/stillpost/client-tui/.github/workflows/release.yml@refs/tags/";

fn e(why: impl Into<String>) -> String {
    why.into()
}

/// One asset of a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

/// A release: its tag and assets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub assets: Vec<Asset>,
    pub html_url: String,
}

/// Reads the GitHub API's release object.
pub fn parse_release(v: &serde_json::Value) -> Result<Release, String> {
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or_else(|| e("the release has no tag"))?
        .to_string();
    let assets = v
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|a| {
                    Some(Asset {
                        name: a.get("name")?.as_str()?.to_string(),
                        url: a.get("browser_download_url")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release {
        tag,
        assets,
        html_url: v
            .get("html_url")
            .and_then(|u| u.as_str())
            .unwrap_or(LATEST_URL)
            .to_string(),
    })
}

/// A three-part version from a tag or version string: `v1.2.3`, `1.2.3`,
/// or `1.2.3-anything` (the suffix is dropped).
pub fn version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().trim_start_matches('v');
    let core = s.split(['-', '+']).next()?;
    let mut it = core.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next().unwrap_or("0").parse().ok()?;
    let c = it.next().unwrap_or("0").parse().ok()?;
    Some((a, b, c))
}

/// Whether `remote` is a newer version than `local`.
pub fn is_newer(remote: &str, local: &str) -> bool {
    match (version(remote), version(local)) {
        (Some(r), Some(l)) => r > l,
        _ => false,
    }
}

/// The target triple this binary is for, as release assets are named.
pub fn target() -> String {
    let arch = std::env::consts::ARCH;
    let os = std::env::consts::OS;
    match os {
        "macos" => format!("{arch}-apple-darwin"),
        "linux" => format!("{arch}-unknown-linux-gnu"),
        "windows" => format!("{arch}-pc-windows-msvc"),
        other => format!("{arch}-{other}"),
    }
}

/// The binary asset for `target`, and its cosign bundle.
pub fn assets_for<'a>(r: &'a Release, target: &str) -> Option<(&'a Asset, &'a Asset)> {
    let name = format!("stillpost-tui-{target}");
    let bin = r.assets.iter().find(|a| a.name == name)?;
    let bundle = r
        .assets
        .iter()
        .find(|a| a.name == format!("{name}.bundle"))?;
    Some((bin, bundle))
}

/// The cosign command that verifies `artifact` against `bundle`, with the
/// workflow identity pinned. It is run, not trusted: a non-zero exit
/// refuses the update.
pub fn cosign_verify(artifact: &Path, bundle: &Path) -> std::process::Command {
    let mut c = std::process::Command::new("cosign");
    c.arg("verify-blob")
        .arg("--bundle")
        .arg(bundle)
        .arg("--certificate-identity-regexp")
        // The dots are regex metacharacters: escape each as \. (a raw
        // string, so the regex sees one backslash, not two).
        .arg(format!("^{}.*$", CERT_IDENTITY.replace('.', r"\.")))
        .arg("--certificate-oidc-issuer")
        .arg(OIDC_ISSUER)
        .arg(artifact);
    c
}

// ---------------------------------------------------------------------------
// The session carried across the restart (no secrets)
// ---------------------------------------------------------------------------

/// The screen to bring back after an update: the account, the open
/// conversation, the selection and the logs. No key, no phrase.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionFile {
    pub active_account: String,
    pub open: Option<String>,
    pub selected: usize,
    #[serde(default)]
    pub pane: String,
    /// Per peer, each log line and whether it came from the peer.
    #[serde(default)]
    pub logs: std::collections::BTreeMap<String, Vec<(bool, String)>>,
}

impl SessionFile {
    pub fn path(storage: &Path) -> PathBuf {
        storage.join("session.json")
    }

    pub fn save(&self, storage: &Path) -> Result<(), String> {
        let raw = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(Self::path(storage), raw).map_err(|e| e.to_string())
    }

    /// Reads and removes it: it is for the next start only.
    pub fn take(storage: &Path) -> Option<Self> {
        let path = Self::path(storage);
        let raw = std::fs::read(&path).ok()?;
        let _ = std::fs::remove_file(&path);
        serde_json::from_slice(&raw).ok()
    }
}

// ---------------------------------------------------------------------------
// The secret handoff (fd 3)
// ---------------------------------------------------------------------------

/// What crosses to the new process: the root key seed and the phrase
/// entropy, when the session holds them. Never written anywhere.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Handoff {
    pub root_seed: Option<Vec<u8>>,
    pub phrase_entropy: Option<[u8; 32]>,
}

impl std::fmt::Debug for Handoff {
    /// Never prints the secrets themselves.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handoff")
            .field("root_seed", &self.root_seed.as_ref().map(|s| s.len()))
            .field("phrase_entropy", &self.phrase_entropy.is_some())
            .finish()
    }
}

impl Handoff {
    /// The wire form: one flag byte, then the seed (length and bytes) and
    /// the entropy, each only when its flag is set.
    pub fn encode(&self) -> Vec<u8> {
        let mut out =
            vec![self.root_seed.is_some() as u8 | ((self.phrase_entropy.is_some() as u8) << 1)];
        if let Some(seed) = &self.root_seed {
            out.extend_from_slice(&(seed.len() as u16).to_be_bytes());
            out.extend_from_slice(seed);
        }
        if let Some(ent) = &self.phrase_entropy {
            out.extend_from_slice(ent);
        }
        out
    }

    /// The inverse, refusing anything that is not exactly one handoff.
    pub fn decode(raw: &[u8]) -> Option<Self> {
        let flags = *raw.first()?;
        if flags & !0b11 != 0 {
            return None;
        }
        let mut i = 1;
        let mut out = Handoff::default();
        if flags & 1 != 0 {
            let len = u16::from_be_bytes(raw.get(i..i + 2)?.try_into().ok()?) as usize;
            i += 2;
            out.root_seed = Some(raw.get(i..i + len)?.to_vec());
            i += len;
        }
        if flags & 2 != 0 {
            out.phrase_entropy = Some(raw.get(i..i + 32)?.try_into().ok()?);
            i += 32;
        }
        (i == raw.len()).then_some(out)
    }

    /// Zeroes the secrets this handoff held.
    pub fn wipe(&mut self) {
        use zeroize::Zeroize;
        if let Some(mut seed) = self.root_seed.take() {
            seed.zeroize();
        }
        if let Some(mut ent) = self.phrase_entropy.take() {
            ent.zeroize();
        }
    }
}

impl Drop for Handoff {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// The child's side: reads the handoff from `fd` at startup, closes it,
/// and wipes it when dropped.
pub struct Incoming {
    fd: i32,
}

impl Incoming {
    /// The fd the environment names, if the process was started by an
    /// update.
    pub fn from_env() -> Option<Self> {
        let fd: i32 = std::env::var("PAMP_HANDOFF_FD").ok()?.parse().ok()?;
        Some(Incoming { fd })
    }

    /// Reads everything the parent wrote and closes the fd.
    pub fn read(&mut self) -> Result<Handoff, String> {
        #[cfg(unix)]
        {
            use std::os::fd::FromRawFd;
            let mut f = unsafe { std::fs::File::from_raw_fd(self.fd) };
            let mut raw = Vec::new();
            f.read_to_end(&mut raw).map_err(|e| e.to_string())?;
            let out = Handoff::decode(&raw).ok_or_else(|| e("a malformed handoff"))?;
            self.fd = -1;
            Ok(out)
        }
        #[cfg(not(unix))]
        {
            Err(e("the handoff needs a unix fd"))
        }
    }
}

/// The child's ready signal: one byte on `PAMP_HANDOFF_READY_FD`, written
/// once the new session has started.
pub fn signal_ready() {
    if let Ok(fd) = std::env::var("PAMP_HANDOFF_READY_FD") {
        if let Ok(fd) = fd.parse::<i32>() {
            #[cfg(unix)]
            unsafe {
                let b = [1u8];
                libc::write(fd, b.as_ptr().cast(), 1);
                libc::close(fd);
            }
            #[cfg(not(unix))]
            let _ = fd;
        }
    }
}

/// The parent's side: starts `binary` with the secrets on fd 3 and a
/// ready pipe, waits for the child's ready byte, and reports whether it
/// came. On success the caller quits (the child owns the terminal).
#[cfg(unix)]
pub fn hand_off(binary: &Path, handoff: &Handoff, args: &[String]) -> Result<(), String> {
    use std::os::fd::IntoRawFd;
    use std::os::unix::process::CommandExt;

    let (mut writer, reader) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
    let (mut ready_r, ready_w) =
        std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
    // The child gets the read end as fd 3 and the ready write end as fd 4.
    let read_fd = reader.into_raw_fd();
    let ready_fd = ready_w.into_raw_fd();
    let mut cmd = std::process::Command::new(binary);
    // The same store and account: the child must reopen the one this
    // session has, not the defaults.
    cmd.args(args);
    cmd.env("PAMP_HANDOFF_FD", "3")
        .env("PAMP_HANDOFF_READY_FD", "4");
    unsafe {
        cmd.pre_exec(move || {
            // Move both ends out of the way first: if either already sits
            // at 3 or 4, the two dup2s would clobber each other.
            let r = libc::fcntl(read_fd, libc::F_DUPFD, 10);
            let w = libc::fcntl(ready_fd, libc::F_DUPFD, 10);
            if r < 0 || w < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::dup2(r, 3) < 0 || libc::dup2(w, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(r);
            libc::close(w);
            // The originals: never the fds we just placed.
            if read_fd != 3 && read_fd != 4 {
                libc::close(read_fd);
            }
            if ready_fd != 3 && ready_fd != 4 {
                libc::close(ready_fd);
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    // The child has its own copies (duped to 3 and 4); the parent's must
    // close, or the ready read below never sees EOF and just times out.
    unsafe {
        libc::close(read_fd);
        libc::close(ready_fd);
    }
    // The secrets go over the pipe, then it closes: the child sees EOF.
    let mut raw = handoff.encode();
    writer.write_all(&raw).map_err(|e| e.to_string())?;
    drop(writer);
    use zeroize::Zeroize;
    raw.zeroize();
    // Wait for the child's ready byte, with a timeout so a broken child
    // does not hang the old session.
    let _ = ready_r.set_read_timeout(Some(std::time::Duration::from_secs(20)));
    let mut b = [0u8; 1];
    match ready_r.read_exact(&mut b) {
        Ok(()) if b[0] == 1 => Ok(()),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            Err(e("the updated client did not start; the old session stays"))
        }
    }
}

/// The parent's side on a platform without fd passing: nothing is applied.
#[cfg(not(unix))]
pub fn hand_off(_binary: &Path, _handoff: &Handoff, _args: &[String]) -> Result<(), String> {
    Err(e(
        "updating in place needs a unix fd handoff; restart by hand",
    ))
}

/// Fetches the latest release from GitHub.
pub fn fetch_latest() -> Result<Release, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(20))
        .build();
    let resp = agent
        .get(LATEST_URL)
        .set("User-Agent", "stillpost-tui")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub: {e}"))?;
    let body = resp.into_string().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    parse_release(&v)
}

/// Downloads `url` to `dest`.
pub fn download(url: &str, dest: &Path) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(120))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", "stillpost-tui")
        .call()
        .map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader();
    let mut f = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    std::io::copy(&mut reader, &mut f).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cosign_identity_regexp_matches_the_real_subject() {
        // What a release certificate carries (v0.19.0's, from cosign):
        let subject = "https://github.com/stillpost/client-tui/.github/workflows/release.yml@refs/tags/v0.19.0";
        let pattern = format!("^{}.*$", CERT_IDENTITY.replace('.', r"\."));
        assert_eq!(
            pattern,
            r"^https://github\.com/stillpost/client-tui/\.github/workflows/release\.yml@refs/tags/.*$"
        );
        assert!(regex_like_match(&pattern, subject));
        // A dot is literal: another character in its place must not match.
        assert!(!regex_like_match(
            &pattern,
            &subject.replace("github.com", "githubXcom")
        ));
        assert!(!regex_like_match(
            &pattern,
            &subject.replace("stillpost", "evilpost")
        ));
    }

    /// The pattern's literal part, for the test (the real matching is cosign's).
    fn regex_like_match(pattern: &str, subject: &str) -> bool {
        let literal = pattern
            .trim_start_matches('^')
            .trim_end_matches(".*$")
            .replace(r"\.", ".");
        subject.starts_with(&literal)
    }

    #[test]
    fn versions_compare() {
        assert!(is_newer("v0.18.0", "0.17.0"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("v0.17.0", "0.17.0"));
        assert!(!is_newer("v0.16.9", "0.17.0"));
        assert!(is_newer("0.17.1-draft", "0.17.0"));
        assert!(!is_newer("nonsense", "0.17.0"));
        assert_eq!(version("v1.2.3-draft"), Some((1, 2, 3)));
        assert_eq!(version("1.2"), Some((1, 2, 0)));
    }

    #[test]
    fn releases_choose_the_platform_assets() {
        let json = serde_json::json!({
            "tag_name": "v0.18.0",
            "html_url": "https://github.example/r",
            "assets": [
                {"name": "stillpost-tui-aarch64-apple-darwin", "browser_download_url": "https://x/a"},
                {"name": "stillpost-tui-aarch64-apple-darwin.bundle", "browser_download_url": "https://x/a.bundle"},
                {"name": "stillpost-tui-x86_64-unknown-linux-gnu", "browser_download_url": "https://x/l"}
            ]
        });
        let r = parse_release(&json).unwrap();
        assert_eq!(r.tag, "v0.18.0");
        let (bin, bundle) = assets_for(&r, "aarch64-apple-darwin").unwrap();
        assert!(bin.url.ends_with("/a"));
        assert!(bundle.url.ends_with("/a.bundle"));
        // No bundle for the Linux asset: it is not offered.
        assert!(assets_for(&r, "x86_64-unknown-linux-gnu").is_none());
        assert!(assets_for(&r, "riscv64-unknown-linux-gnu").is_none());
        // A release with no tag is refused.
        assert!(parse_release(&serde_json::json!({})).is_err());
    }

    #[test]
    fn the_handoff_round_trips_and_refuses_junk() {
        let h = Handoff {
            root_seed: Some(vec![7u8; 153]),
            phrase_entropy: Some([9u8; 32]),
        };
        assert_eq!(Handoff::decode(&h.encode()), Some(h.clone()));
        let empty = Handoff::default();
        assert_eq!(Handoff::decode(&empty.encode()), Some(empty));
        let only_root = Handoff {
            root_seed: Some(vec![1u8; 153]),
            phrase_entropy: None,
        };
        assert_eq!(Handoff::decode(&only_root.encode()), Some(only_root));
        // Truncated, over-long, or with unknown flags: refused.
        let mut cut = h.encode();
        cut.pop();
        assert_eq!(Handoff::decode(&cut), None);
        let mut extra = h.encode();
        extra.push(0);
        assert_eq!(Handoff::decode(&extra), None);
        assert_eq!(Handoff::decode(&[0b100]), None);
    }

    #[test]
    fn the_session_file_round_trips_without_secrets() {
        let dir = std::env::temp_dir().join(format!("stillpost-session-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = SessionFile {
            active_account: "main".into(),
            open: Some("ab".repeat(48)),
            selected: 3,
            pane: "log".into(),
            logs: std::collections::BTreeMap::from([(
                "ab".repeat(48),
                vec![(true, "hi".to_string()), (false, "hello".to_string())],
            )]),
        };
        s.save(&dir).unwrap();
        let raw = std::fs::read_to_string(SessionFile::path(&dir)).unwrap();
        assert!(!raw.contains("seed") && !raw.contains("phrase"));
        assert_eq!(SessionFile::take(&dir), Some(s));
        // Taken once: it is for the next start only.
        assert_eq!(SessionFile::take(&dir), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn hand_off_passes_the_secrets_and_the_args_and_waits_for_ready() {
        // A scripted child instead of the TUI: it reads fd 3 into a file,
        // proves it got the arguments, and writes the ready byte on fd 4.
        let out = std::env::temp_dir().join(format!("stillpost-handed-{}", std::process::id()));
        let h = Handoff {
            root_seed: Some(vec![5u8; 153]),
            phrase_entropy: Some([6u8; 32]),
        };
        let script = format!(
            "test \"$1\" = marker && cat <&3 > {}; printf '\\1' >&4",
            out.display()
        );
        let args = vec![
            "-c".to_string(),
            script,
            "sh".to_string(),
            "marker".to_string(),
        ];
        hand_off(std::path::Path::new("sh"), &h, &args).expect("the child starts and signals");
        let got = std::fs::read(&out).unwrap();
        assert_eq!(Handoff::decode(&got), Some(h.clone()));
        let _ = std::fs::remove_file(out);
        // A child that never signals is an error, not a hang forever.
        let args = vec!["-c".to_string(), "exit 0".to_string()];
        assert!(hand_off(std::path::Path::new("sh"), &h, &args).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_child_reads_the_secrets_from_the_inherited_fd() {
        // The real fd path: a child (sh) reads fd 3 into a file, as the
        // updated binary would read it at startup.
        use std::os::fd::IntoRawFd;
        use std::os::unix::process::CommandExt;
        let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
        let read_fd = reader.into_raw_fd();
        let out = std::env::temp_dir().join(format!("stillpost-handoff-{}", std::process::id()));
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg(format!("cat <&3 > {}", out.display()));
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(read_fd, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(read_fd);
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        let h = Handoff {
            root_seed: Some(vec![3u8; 153]),
            phrase_entropy: Some([4u8; 32]),
        };
        writer.write_all(&h.encode()).unwrap();
        drop(writer);
        assert!(child.wait().unwrap().success());
        let got = std::fs::read(&out).unwrap();
        assert_eq!(Handoff::decode(&got), Some(h));
        let _ = std::fs::remove_file(out);
    }
}
