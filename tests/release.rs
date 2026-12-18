//! The real release path, against GitHub: fetching the latest release,
//! choosing this platform's assets, downloading them and verifying the
//! cosign bundle. It needs the network and cosign, so it is ignored by
//! default; run it with:
//!
//!   cargo test --test release -- --ignored --nocapture

use stillpost_tui::update::{assets_for, cosign_verify, download, fetch_latest, is_newer, target};

#[test]
#[ignore = "needs the network and cosign"]
fn the_latest_release_verifies_for_this_platform() {
    let release = fetch_latest().expect("the latest release");
    println!("latest: {}", release.tag);
    assert!(is_newer(&release.tag, "0.0.1"));
    let target = target();
    let (bin, bundle) =
        assets_for(&release, &target).unwrap_or_else(|| panic!("no assets for {target}"));
    let dir = std::env::temp_dir().join(format!("stillpost-release-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bin_path = dir.join(&bin.name);
    let bundle_path = dir.join(&bundle.name);
    download(&bin.url, &bin_path).expect("the binary");
    download(&bundle.url, &bundle_path).expect("the bundle");
    assert!(std::fs::metadata(&bin_path).unwrap().len() > 1_000_000);
    let status = cosign_verify(&bin_path, &bundle_path)
        .status()
        .expect("cosign runs");
    println!("cosign: {status}");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(status.success(), "the release signature must verify");
}
