//! Explicit release checks and verified Linux binary replacement. No automatic download.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Debug)]
pub struct Artifact {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}
#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub artifact: Option<Artifact>,
}
#[derive(Clone, Debug)]
pub enum Check {
    NoPublishedRelease,
    Current,
    Available(Release),
}
#[derive(Deserialize)]
struct Published {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}
pub fn repository(value: &str) -> Result<(), String> {
    let valid = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    };
    if !value
        .split_once('/')
        .is_some_and(|(owner, name)| valid(owner) && valid(name))
    {
        return Err("Use a GitHub repository in owner/name form".into());
    }
    Ok(())
}
fn asset_name() -> String {
    format!("heron-brush-linux-{}", std::env::consts::ARCH)
}
pub fn parse_release_list(
    bytes: &[u8],
    repo: &str,
    current: &str,
    include_pre: bool,
) -> Result<Check, String> {
    repository(repo)?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("Release metadata exceeds 2 MiB".into());
    }
    let current = semver::Version::parse(current).map_err(|e| e.to_string())?;
    let releases: Vec<Published> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let Some((version, release)) = releases
        .into_iter()
        .filter(|r| !r.draft && (include_pre || !r.prerelease))
        .filter_map(|r| {
            let tag = r.tag_name.strip_prefix('v').unwrap_or(&r.tag_name);
            let version = semver::Version::parse(tag).ok()?;
            (include_pre || version.pre.is_empty()).then_some((version, r))
        })
        .reduce(|best, candidate| {
            if candidate.0.cmp_precedence(&best.0).is_gt() {
                candidate
            } else {
                best
            }
        })
    else {
        return Ok(Check::NoPublishedRelease);
    };
    // Build metadata is not part of semantic version precedence.
    if !version.cmp_precedence(&current).is_gt() {
        return Ok(Check::Current);
    }
    let page_prefix = format!("https://github.com/{repo}/releases/");
    if !release.html_url.starts_with(&page_prefix) {
        return Err("Release page does not belong to the configured repository".into());
    }
    let download_prefix = format!("https://github.com/{repo}/releases/download/");
    let artifact = if cfg!(target_os = "linux") {
        let expected = asset_name();
        release.assets.into_iter().find_map(|asset| {
            if asset.name != expected
                || !asset.browser_download_url.starts_with(&download_prefix)
                || asset.size < 20
                || asset.size > 512 * 1024 * 1024
            {
                return None;
            }
            let hash = asset.digest?.strip_prefix("sha256:")?.to_owned();
            if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            Some(Artifact {
                url: asset.browser_download_url,
                sha256: hash.to_ascii_lowercase(),
                size: asset.size,
            })
        })
    } else {
        None
    };
    Ok(Check::Available(Release {
        version: version.to_string(),
        url: release.html_url,
        artifact,
    }))
}
fn client() -> Result<reqwest::blocking::Client, String> {
    // Deprecated for its lack of post-quantum key exchange, which GitHub does not require.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let _ = provider.install_default();
    reqwest::blocking::Client::builder()
        .https_only(true)
        .timeout(std::time::Duration::from_secs(120))
        .connect_timeout(std::time::Duration::from_secs(15))
        .user_agent(concat!("HeronBrush/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())
}
pub fn check(repo: &str, include_pre: bool) -> Result<Check, String> {
    repository(repo)?;
    let response = client()?
        .get(format!(
            "https://api.github.com/repos/{repo}/releases?per_page=30"
        ))
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| e.to_string())?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Check::NoPublishedRelease);
    }
    let response = response.error_for_status().map_err(|e| e.to_string())?;
    let mut bytes = vec![];
    response
        .take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    parse_release_list(&bytes, repo, env!("CARGO_PKG_VERSION"), include_pre)
}
pub fn executable() -> Result<PathBuf, String> {
    if !cfg!(target_os = "linux") {
        return Err("Use the release downloads for this platform".into());
    }
    if std::env::var_os("APPIMAGE").is_some() {
        return Err("Use release downloads to update an AppImage package".into());
    }
    std::env::current_exe().map_err(|e| e.to_string())
}
pub fn install(
    artifact: &Artifact,
    target: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(u64, u64),
) -> Result<(), String> {
    let response = client()?
        .get(&artifact.url)
        .send()
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;
    install_stream(response, artifact, target, cancel, progress)
}
/// What the extension of a download in progress starts with.
const PENDING: &str = "update-pending";

/// Deletes downloads beside `target` that no running editor can still be writing.
fn remove_abandoned_downloads(target: &Path) {
    let (Some(folder), Some(stem)) = (target.parent(), target.file_stem()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let ours = path.file_stem() == Some(stem)
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.starts_with(PENDING));
        let day = std::time::Duration::from_secs(24 * 60 * 60);
        let old = entry
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)
            .and_then(|metadata| metadata.modified().ok()?.elapsed().ok())
            .is_some_and(|age| age > day);
        if ours && old {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Copies a file with its permissions, all of it on the disk on return.
fn copy_synced(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    std::fs::File::open(to)?.sync_all()
}

fn install_stream(
    mut input: impl Read,
    artifact: &Artifact,
    target: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(u64, u64),
) -> Result<(), String> {
    let old = std::fs::metadata(target).map_err(|e| e.to_string())?;
    if !old.is_file() {
        return Err("The running application is not a replaceable file".into());
    }
    remove_abandoned_downloads(target);
    static ATTEMPT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    // A name of its own for every attempt: a download left by a killed editor must not
    // block the next one, and two editors must not write into the same file.
    let pending = target.with_extension(format!(
        "{PENDING}-{}-{}",
        std::process::id(),
        ATTEMPT.fetch_add(1, Ordering::Relaxed)
    ));
    let backup = target.with_extension("update-backup");
    // Arm the guard only after exclusive creation. Closing the output first also
    // permits cleanup on platforms that do not unlink an open file.
    struct Pending<'a>(Option<&'a Path>);
    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            if let Some(path) = self.0 {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    let mut guard = Pending(None);
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)
        .map_err(|e| format!("{}: {e}", pending.display()))?;
    guard.0 = Some(&pending);
    let mut hash = Sha256::new();
    let mut count = 0;
    let mut bytes = [0; 65536];
    let mut header = Vec::with_capacity(20);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Update stopped".into());
        }
        let size = input.read(&mut bytes).map_err(|e| e.to_string())?;
        if size == 0 {
            break;
        }
        count += size as u64;
        if count > artifact.size {
            return Err("Update is larger than its published size".into());
        }
        if header.len() < 20 {
            header.extend_from_slice(&bytes[..size.min(20 - header.len())]);
        }
        hash.update(&bytes[..size]);
        output
            .write_all(&bytes[..size])
            .map_err(|e| e.to_string())?;
        progress(count, artifact.size);
    }
    let digest = hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    if count != artifact.size || digest != artifact.sha256 {
        return Err("Update size or SHA-256 digest does not match; application retained".into());
    }
    if header.len() < 20 || &header[..4] != b"\x7fELF" || header[4] != 2 || header[5] != 1 {
        return Err("The update is not a supported Linux executable".into());
    }
    let machine = u16::from_le_bytes([header[18], header[19]]);
    let expected = match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => return Err("Automatic installation is unavailable on this architecture".into()),
    };
    if machine != expected {
        return Err("Update architecture does not match this application".into());
    }
    output
        .set_permissions(old.permissions())
        .map_err(|e| e.to_string())?;
    output.sync_all().map_err(|e| e.to_string())?;
    drop(output);
    if cancel.load(Ordering::Relaxed) {
        return Err("Update stopped".into());
    }
    match std::fs::remove_file(&backup) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(error.to_string());
        }
        _ => {}
    }
    // The backup is a second name for the same file, so the application keeps its own until
    // the rename below replaces it in one step.
    if std::fs::hard_link(target, &backup).is_err() {
        if let Err(error) = copy_synced(target, &backup) {
            let _ = std::fs::remove_file(&backup);
            return Err(error.to_string());
        }
    }
    std::fs::rename(&pending, target).map_err(|error| {
        let _ = std::fs::remove_file(&backup);
        error.to_string()
    })?;
    guard.0 = None;
    // The new names are on the disk once their folder is. The update itself is done.
    #[cfg(unix)]
    if let Some(folder) = target.parent().and_then(|p| std::fs::File::open(p).ok()) {
        let _ = folder.sync_all();
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    fn payload() -> Vec<u8> {
        let mut bytes = vec![0; 64];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        let machine: u16 = if std::env::consts::ARCH == "aarch64" {
            183
        } else {
            62
        };
        bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        bytes
    }
    #[cfg(target_os = "linux")]
    fn artifact(bytes: &[u8]) -> Artifact {
        Artifact {
            url: String::new(),
            size: bytes.len() as u64,
            sha256: Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
        }
    }
    #[test]
    fn release_selection_uses_semver_precedence_and_prerelease_tags() {
        let repo = "team/project";
        let bytes = serde_json::to_vec(&serde_json::json!([
            {"tag_name":"v1.0.0+build.2","html_url":"https://github.com/team/project/releases/tag/v1.0.0"},
            {"tag_name":"v2.0.0-rc.1","html_url":"https://github.com/team/project/releases/tag/v2.0.0-rc.1"}
        ])).unwrap();
        assert!(matches!(
            parse_release_list(&bytes, repo, "1.0.0+build.1", false).unwrap(),
            Check::Current
        ));
        let Check::Available(release) = parse_release_list(&bytes, repo, "1.0.0", true).unwrap()
        else {
            panic!()
        };
        assert_eq!(release.version, "2.0.0-rc.1");
    }

    #[test]
    fn release_selection_excludes_drafts_prereleases_and_untrusted_assets() {
        let repo = "MojzisekJan/HeronBrush";
        let bytes=serde_json::to_vec(&serde_json::json!([
            {"tag_name":"v1.0.0","html_url":format!("https://github.com/{repo}/releases/tag/v1.0.0"),"assets":[]},
            {"tag_name":"v2.0.0-beta.1","html_url":"ignored","prerelease":true},
            {"tag_name":"v3.0.0","html_url":"ignored","draft":true}
        ])).unwrap();
        let Check::Available(release) =
            parse_release_list(&bytes, repo, "0.1.0-alpha.2", false).unwrap()
        else {
            panic!()
        };
        assert_eq!(release.version, "1.0.0");
        assert!(release.artifact.is_none());
        assert!(matches!(
            parse_release_list(b"[]", repo, "1.0.0", false).unwrap(),
            Check::NoPublishedRelease
        ));
        assert!(repository("../bad").is_err());
        assert!(parse_release_list(&bytes, repo, "0.1.0", true).is_err());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_whole_and_trusted_asset_is_offered_for_installation() {
        let repo = "team/project";
        let url = format!("https://github.com/{repo}/releases/download/v2.0.0/app");
        let digest = format!("sha256:{}", "AB".repeat(32));
        let artifact = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut asset = serde_json::json!({
                "name": asset_name(),
                "browser_download_url": url,
                "size": 20,
                "digest": digest,
            });
            change(&mut asset);
            let bytes = serde_json::to_vec(&serde_json::json!([{
                "tag_name": "v2.0.0",
                "html_url": format!("https://github.com/{repo}/releases/tag/v2.0.0"),
                "assets": [asset],
            }]))
            .unwrap();
            match parse_release_list(&bytes, repo, "1.0.0", false).unwrap() {
                Check::Available(release) => release.artifact,
                _ => panic!("a newer release is available"),
            }
        };
        let found = artifact(&|_| {}).expect("a valid asset");
        assert_eq!(
            (found.url.as_str(), found.size, found.sha256),
            (url.as_str(), 20, "ab".repeat(32))
        );
        let largest = 512 * 1024 * 1024u64;
        assert!(artifact(&|a| a["size"] = largest.into()).is_some());
        for (field, value) in [
            ("name", "heron-brush-linux".into()),
            (
                "browser_download_url",
                "https://example.org/team/project/releases/download/v2.0.0/app".into(),
            ),
            (
                "browser_download_url",
                "https://github.com/team/other/releases/download/v2.0.0/app".into(),
            ),
            ("size", 19.into()),
            ("size", (largest + 1).into()),
            ("digest", serde_json::Value::Null),
            ("digest", format!("sha1:{}", "ab".repeat(32)).into()),
            ("digest", format!("sha256:{}", "a".repeat(63)).into()),
            ("digest", format!("sha256:{}", "g".repeat(64)).into()),
        ] {
            let refused = artifact(&|a| a[field] = value.clone());
            assert!(refused.is_none(), "{field} {value}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_swap_leaves_the_application_in_place() {
        let dir = std::env::temp_dir().join(format!("heron-update-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("heron-brush");
        std::fs::write(&target, b"original").unwrap();
        // A folder where the backup goes stops the update just before the swap.
        let backup = target.with_extension("update-backup");
        std::fs::create_dir(&backup).unwrap();
        let bytes = payload();
        let install = || {
            install_stream(
                bytes.as_slice(),
                &artifact(&bytes),
                &target,
                &AtomicBool::new(false),
                |_, _| {},
            )
        };
        assert!(install().is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        std::fs::remove_dir(&backup).unwrap();
        // The backup is the file that was running, not a copy written over it.
        let running = std::fs::File::open(&target).unwrap();
        install().unwrap();
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            std::fs::metadata(&backup).unwrap().ino(),
            running.metadata().unwrap().ino()
        );
        assert_eq!(std::fs::read(&target).unwrap(), bytes);
        copy_synced(&target, &backup).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), bytes);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bad_digest_and_cancel_preserve_original_and_verified_install_keeps_backup() {
        let dir = std::env::temp_dir().join(format!("heron-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("heron-brush");
        std::fs::write(&target, b"original").unwrap();
        let bytes = payload();
        let mut bad = artifact(&bytes);
        bad.sha256 = "0".repeat(64);
        assert!(install_stream(
            bytes.as_slice(),
            &bad,
            &target,
            &AtomicBool::new(false),
            |_, _| {}
        )
        .is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        let good = artifact(&bytes);
        assert!(install_stream(
            bytes.as_slice(),
            &good,
            &target,
            &AtomicBool::new(true),
            |_, _| {}
        )
        .is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        let pending = target.with_extension("update-pending");
        let unwind = std::panic::catch_unwind(|| {
            let _ = install_stream(
                bytes.as_slice(),
                &good,
                &target,
                &AtomicBool::new(false),
                |_, _| panic!("interrupted progress"),
            );
        });
        assert!(unwind.is_err());
        let downloads = || {
            std::fs::read_dir(target.parent().unwrap())
                .unwrap()
                .filter(|entry| {
                    let name = entry.as_ref().unwrap().file_name();
                    name.to_string_lossy().contains(PENDING)
                })
                .count()
        };
        assert_eq!(downloads(), 0);
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        // A download another editor may be writing is left alone, an old one is not.
        std::fs::write(&pending, b"another operation").unwrap();
        let abandoned = target.with_extension("update-pending-1-0");
        std::fs::File::create(&abandoned)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(200_000))
            .unwrap();
        let mut wrong_arch = bytes.clone();
        wrong_arch[18..20].copy_from_slice(&0_u16.to_le_bytes());
        assert!(install_stream(
            wrong_arch.as_slice(),
            &artifact(&wrong_arch),
            &target,
            &AtomicBool::new(false),
            |_, _| {}
        )
        .is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        install_stream(
            bytes.as_slice(),
            &good,
            &target,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), bytes);
        assert_eq!(
            std::fs::read(target.with_extension("update-backup")).unwrap(),
            b"original"
        );
        assert_eq!(std::fs::read(&pending).unwrap(), b"another operation");
        assert_eq!(downloads(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
