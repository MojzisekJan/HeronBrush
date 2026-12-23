//! Numbered backups of the open map, written on a timer.
//!
//! Every [`Autosaver::interval`], a modified map with a path on disk is saved to `<map
//! dir>/autosave/<name>.<n>.map`. Once [`Autosaver::max_backups`] is reached, the oldest backups
//! are removed and the survivors are numbered `1..=n`.
//!
//! Autosaves wait until [`Document::in_transaction`] is false. The interval and backup limit are
//! fixed defaults.
//!
//! [`recovery`] keeps a second kind of copy, for crashes: in the profile, for untitled maps
//! too, every half minute or so, and offered back when the editor starts again.

use std::path::{Path, PathBuf};
use web_time::{Duration, Instant};

use crate::document::Document;
use crate::i18n::fill;

/// The gap between autosave attempts.
pub const INTERVAL: Duration = Duration::from_secs(10 * 60);

/// The maximum number of backups to retain.
pub const MAX_BACKUPS: usize = 50;

/// The shortest wait [`Autosaver::next_due`] asks for.
pub const MIN_RETRY: Duration = Duration::from_secs(1);

/// Writes numbered backups of a document on a timer.
pub struct Autosaver {
    interval: Duration,
    max_backups: usize,
    last_save: Instant,
    retry_after: Option<Instant>,
    saved_revision: (u64, u64),
    #[cfg(not(target_arch = "wasm32"))]
    writer: Option<BackupWriter>,
}

#[cfg(not(target_arch = "wasm32"))]
struct BackupWriter {
    revision: (u64, u64),
    handle: std::thread::JoinHandle<std::io::Result<Backup>>,
}

fn revision(doc: &Document) -> (u64, u64) {
    (doc.generation(), doc.modification_count())
}

impl Autosaver {
    /// A saver with the default interval and backup count.
    pub fn new(document: &Document) -> Self {
        Self::with(document, INTERVAL, MAX_BACKUPS)
    }

    /// A saver with an explicit interval and backup count, as the tests use.
    pub fn with(document: &Document, interval: Duration, max_backups: usize) -> Self {
        Self {
            interval,
            max_backups: max_backups.max(1),
            last_save: Instant::now(),
            retry_after: None,
            saved_revision: revision(document),
            #[cfg(not(target_arch = "wasm32"))]
            writer: None,
        }
    }

    /// How long until [`Autosaver::trigger`] is worth calling again, for a frontend that
    /// sleeps until something happens rather than ticking: `None` while there is nothing
    /// new to back up (the next edit wakes the frontend anyway). Never under
    /// [`MIN_RETRY`], so a backup that cannot happen yet -- a drag held still, a write
    /// that failed -- is retried at that pace rather than in a busy loop.
    pub fn next_due(&self, document: &Document) -> Option<Duration> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.writer.is_some() {
            return Some(MIN_RETRY);
        }
        if !document.is_modified()
            || revision(document) == self.saved_revision
            || !document.path.as_deref().is_some_and(crate::files::is_file)
        {
            return None;
        }
        Some(
            self.interval
                .saturating_sub(self.last_save.elapsed())
                .max(MIN_RETRY),
        )
    }

    fn due<'a>(&self, document: &'a Document) -> Option<&'a Path> {
        if !document.is_modified()
            || revision(document) == self.saved_revision
            || self.retry_after.is_some_and(|until| Instant::now() < until)
            || self.last_save.elapsed() < self.interval
            || document.in_transaction()
        {
            return None;
        }
        document
            .path
            .as_deref()
            .filter(|path| crate::files::is_file(path))
    }

    fn complete(
        &mut self,
        revision: (u64, u64),
        result: std::io::Result<Backup>,
    ) -> Option<PathBuf> {
        match result {
            Ok(Backup { path, rotation }) => {
                // The copy is on disk, so this is no reason to write another one.
                if let Some(error) = rotation {
                    crate::complain!("{}", fill("Autosave failed: {}", &[&error.to_string()]));
                }
                self.retry_after = None;
                self.last_save = Instant::now();
                self.saved_revision = revision;
                Some(path)
            }
            Err(error) => {
                // A failed attempt must not restart on every repaint. A competing
                // editor rotating copies is expected and doesn't need a warning.
                self.retry_after = Some(Instant::now() + MIN_RETRY);
                if error.kind() != std::io::ErrorKind::WouldBlock {
                    crate::complain!("{}", fill("Autosave failed: {}", &[&error.to_string()]));
                }
                None
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn finish(&mut self) -> Option<PathBuf> {
        let writer = self.writer.take()?;
        let result = writer
            .handle
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("Backup worker stopped")));
        self.complete(writer.revision, result)
    }

    /// The desktop frame loop polls a single writer. Formatting, file writes
    /// and rotation run off the UI thread, in that order.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn poll(&mut self, document: &Document) -> Option<PathBuf> {
        if let Some(writer) = &self.writer {
            if !writer.handle.is_finished() {
                return None;
            }
            return self.finish();
        }
        let map = self.due(document)?.to_owned();
        let revision = revision(document);
        let max = self.max_backups;
        let start = || -> std::io::Result<_> {
            // All numbered copies share this directory. Resolve imported
            // resources relative to it before the worker takes ownership.
            let folder = backup_dir(&map);
            crate::files::create_dir_all(&folder)?;
            let snapshot = document.backup_snapshot(&folder.join("backup.map"))?;
            std::thread::Builder::new()
                .name("map backup".into())
                .spawn(move || {
                    let text = snapshot();
                    autosave_with(&map, max, |path| crate::files::write_atomic(path, text))
                })
        };
        match start() {
            Ok(handle) => self.writer = Some(BackupWriter { revision, handle }),
            Err(error) => return self.complete(revision, Err(error)),
        }
        None
    }

    #[cfg(target_arch = "wasm32")]
    pub fn poll(&mut self, document: &Document) -> Option<PathBuf> {
        self.trigger(document)
    }

    /// A synchronous checkpoint for shutdown and callers that need the path now.
    pub fn trigger(&mut self, document: &Document) -> Option<PathBuf> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = self.finish() {
            if self.due(document).is_none() {
                return Some(path);
            }
        }
        let map_path = self.due(document)?;
        self.complete(
            revision(document),
            autosave(document, map_path, self.max_backups),
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Autosaver {
    fn drop(&mut self) {
        self.finish();
    }
}

fn backup_dir(map_path: &Path) -> PathBuf {
    map_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("autosave")
}

/// A backup that was written.
#[derive(Debug)]
struct Backup {
    path: PathBuf,
    /// Why the older backups could not be deleted or renumbered, if they could not.
    rotation: Option<std::io::Error>,
}

/// Writes one backup and rotates the folder around it.
fn autosave(document: &Document, map_path: &Path, max_backups: usize) -> std::io::Result<Backup> {
    autosave_with(map_path, max_backups, |path| document.save_copy_to(path))
}

fn autosave_with(
    map_path: &Path,
    max_backups: usize,
    write: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<Backup> {
    let dir = backup_dir(map_path);
    crate::files::create_dir_all(&dir)?;

    let basename = map_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("map");

    // Hold one stable inode from enumeration through the last rename. Removing
    // it on unlock would allow a new writer to lock a different inode.
    #[cfg(not(target_arch = "wasm32"))]
    let _guard = {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(format!(".{basename}.lock")))?;
        crate::files::try_lock_briefly(&file).map_err(std::io::Error::from)?;
        file
    };
    let mut backups = collect_backups(&dir, basename)?;
    let last = backups
        .last()
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .and_then(|name| backup_number(name, basename))
        .unwrap_or(0);
    let next = last
        .checked_add(1)
        .ok_or_else(|| std::io::Error::other("backup number overflow"))?;
    let path = dir.join(backup_name(basename, next));
    // Preserve every known-good backup until the replacement is fully written.
    write(&path)?;
    backups.push(path);
    let rotation = thin_backups(&mut backups, max_backups.max(1))
        .and_then(|()| clean_backups(&dir, basename, &mut backups))
        .err();
    Ok(Backup {
        path: backups
            .last()
            .expect("at least the new backup remains")
            .clone(),
        rotation,
    })
}

/// The name of the `index`th backup: `<basename>.<index>.map`.
fn backup_name(basename: &str, index: usize) -> String {
    format!("{basename}.{index}.map")
}

/// Reads the number out of a backup's file name, or `None` if it is not one.
///
/// `makeBackupPathMatcher`: the name has to be `<basename>.<digits>.map` with the number
/// above zero and no leading zeros. `<basename>.1-crash.map` is not a backup -- the part between the dots is
/// not all digits -- so a crash file left in the folder is stepped over.
fn backup_number(name: &str, basename: &str) -> Option<usize> {
    let middle = name
        .strip_prefix(basename)?
        .strip_prefix('.')?
        .strip_suffix(".map")?;
    if middle.is_empty()
        || middle.starts_with('0')
        || !middle.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    middle.parse().ok().filter(|&number| number > 0)
}

/// Lists the folder's backups for this map, oldest first.
fn collect_backups(dir: &Path, basename: &str) -> std::io::Result<Vec<PathBuf>> {
    let mut found: Vec<(usize, PathBuf)> = Vec::new();
    for path in crate::files::read_dir(dir)? {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if let Some(number) = backup_number(name, basename) {
            if crate::files::is_file(&path) {
                found.push((number, path));
            }
        }
    }
    found.sort_unstable_by_key(|(number, _)| *number);
    Ok(found.into_iter().map(|(_, path)| path).collect())
}

/// Deletes the oldest backups after the new backup is safely on disk.
///
/// The input includes the newly written backup, so cleanup never sacrifices a good
/// copy to make room for a write that could fail.
fn thin_backups(backups: &mut Vec<PathBuf>, max_backups: usize) -> std::io::Result<()> {
    if backups.len() <= max_backups {
        return Ok(());
    }
    let surplus = backups.len() - max_backups;
    // One that cannot be deleted does not keep the rest.
    let mut result = Ok(());
    for path in backups.drain(..surplus) {
        result = result.and(crate::files::remove_file(&path));
    }
    result
}

/// Renumbers the remaining backups so they run `1..=n` with no gaps.
///
/// `cleanBackups`: the list is sorted ascending and the target number at each position
/// is never larger than the number already there, so renaming front to back never lands
/// on a file still waiting its turn.
fn clean_backups(dir: &Path, basename: &str, backups: &mut [PathBuf]) -> std::io::Result<()> {
    for (index, path) in backups.iter_mut().enumerate() {
        let wanted = dir.join(backup_name(basename, index + 1));
        if *path != wanted {
            crate::files::rename(path, &wanted)?;
            *path = wanted;
        }
    }
    Ok(())
}

/// Crash recovery: a copy of the open map in the profile, kept while it has unsaved
/// changes, so a crash or a killed process loses at most the last interval of work.
///
/// Unlike the numbered backups above, which only maps already saved somewhere get, and
/// which sit beside the map every ten minutes, the recovery copy covers untitled maps
/// too and is written after `interval` once editing pauses for [`QUIET`]. It lives in
/// `<profile>/recovery` as `<name>.map` (the map as a save would write it, with the
/// material paths, no imported models copied) and `<name>.meta` (where the map came from,
/// when the copy was made, and which running editor made it), each written atomically,
/// the map first. The copy goes away when the map is saved, closed or its changes
/// discarded. A copy whose editor is no longer running is offered on the next start.
#[cfg(not(target_arch = "wasm32"))]
pub mod recovery {
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use web_time::{Duration, Instant};

    use crate::document::Document;

    /// How long editing has to pause before a copy is written, so a copy is not
    /// written in the middle of a run of edits.
    pub const QUIET: Duration = Duration::from_secs(3);

    /// The default gap between copies.
    pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(30);

    /// The profile folder copies are kept in.
    pub fn dir() -> PathBuf {
        crate::preferences::config_dir().join("recovery")
    }

    /// This running editor: its process id and a token that tells it from a later
    /// process given the same id.
    fn instance() -> &'static (u32, String) {
        static INSTANCE: OnceLock<(u32, String)> = OnceLock::new();
        INSTANCE.get_or_init(|| {
            let pid = std::process::id();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            (pid, format!("{pid}-{nanos:x}"))
        })
    }

    /// Recreate the marker after failed registration, a deleted directory or
    /// unregistering and opening another editor in this process.
    fn register(dir: &Path) -> std::io::Result<()> {
        let (pid, token) = instance();
        let marker = dir.join(format!("instance-{pid}"));
        if crate::files::read_to_string(&marker).is_ok_and(|held| held == *token) {
            return Ok(());
        }
        crate::files::create_dir_all(dir)?;
        crate::files::write_atomic_private(&marker, token)?;
        for path in crate::files::read_dir(dir).unwrap_or_default() {
            let Some(other) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("instance-"))
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            if other != *pid && !alive(other) {
                let _ = crate::files::remove_file(&path);
            }
        }
        Ok(())
    }

    /// Unregisters this editor at a clean exit.
    pub fn unregister(dir: &Path) {
        let (pid, _) = instance();
        let _ = crate::files::remove_file(&dir.join(format!("instance-{pid}")));
    }

    /// Whether a process with this id is running.
    fn alive(pid: u32) -> bool {
        if pid == std::process::id() {
            return true;
        }
        #[cfg(target_os = "linux")]
        {
            Path::new("/proc").join(pid.to_string()).exists()
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        }
        #[cfg(windows)]
        {
            std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                .output()
                .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()))
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    }

    /// Whether the editor that wrote a copy is still running: its process is, and its
    /// mark still holds the token the copy names.
    fn running(dir: &Path, pid: u32, token: &str) -> bool {
        alive(pid)
            && crate::files::read_to_string(&dir.join(format!("instance-{pid}")))
                .is_ok_and(|held| held.trim() == token)
    }

    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    // Keep saved= in seconds for the UI and old readers. The source stamp
    // identifies the file at snapshot time, independently of the worker's clock.
    pub(super) fn source_stamp(path: &Path) -> Option<String> {
        let metadata = std::fs::metadata(path).ok()?;
        let modified = metadata
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(format!("{}:{}", modified.as_nanos(), metadata.len()))
    }

    /// FNV-1a, for a short stable name from a path.
    fn fnv(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// Keeps the recovery copy of one document.
    pub struct Recovery {
        dir: PathBuf,
        enabled: bool,
        interval: Duration,
        quiet: Duration,
        /// The name of this document's files, without extension.
        stem: String,
        generation: u64,
        source: Option<PathBuf>,
        /// The edit count last seen, and when it changed.
        seen: u64,
        edited: Instant,
        /// The edit count and time of the last copy written.
        written: Option<(u64, Instant)>,
        writer: Option<(u64, std::thread::JoinHandle<std::io::Result<()>>)>,
        failed: Option<Instant>,
        // Keep the previous process's files until both replacement writes succeed.
        adopted: Option<Orphan>,
    }

    impl Recovery {
        /// Copies for `document` in `dir`, on or off, every `interval` at most.
        pub fn new(dir: PathBuf, document: &Document, enabled: bool, interval: Duration) -> Self {
            if enabled {
                let _ = register(&dir);
            }
            let stem = Self::stem_for(document);
            Self {
                dir,
                enabled,
                interval: interval.max(Duration::from_secs(1)),
                quiet: QUIET,
                stem,
                generation: document.generation(),
                source: document.path.clone(),
                seen: document.modification_count(),
                edited: Instant::now(),
                written: None,
                writer: None,
                failed: None,
                adopted: None,
            }
        }

        /// The same with another pause before a copy, as the tests use.
        pub fn with_quiet(mut self, quiet: Duration, interval: Duration) -> Self {
            self.quiet = quiet;
            self.interval = interval;
            self
        }

        /// Waits for a write in progress, as the tests do before looking at the disk.
        pub fn settle(&mut self) {
            self.finish_writer();
        }

        #[cfg(test)]
        pub(super) fn fail_metadata_for_test(&self) -> PathBuf {
            let path = self.meta_file();
            std::fs::create_dir(&path).unwrap();
            path
        }

        #[cfg(test)]
        pub(super) fn wait_for_writer_for_test(&self) {
            while self.writer.as_ref().is_some_and(|(_, w)| !w.is_finished()) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// The files' name: the map's own name and a hash of its full path, or
        /// "untitled". Include both the editor and document identities: two
        /// untitled maps in the same process must not replace each other's copies.
        fn stem_for(document: &Document) -> String {
            let (_, token) = instance();
            let generation = document.generation();
            match document.path.as_deref() {
                Some(path) => {
                    let name: String = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("map")
                        .chars()
                        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                        .take(40)
                        .collect();
                    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
                    format!(
                        "{name}-{:016x}-{token}-{generation}",
                        fnv(&full.to_string_lossy())
                    )
                }
                None => format!("untitled-{token}-{generation}"),
            }
        }

        /// Turns copies on or off and sets the interval, as the preferences say.
        pub fn set_options(&mut self, enabled: bool, interval: Duration) {
            if enabled && !self.enabled {
                let _ = register(&self.dir);
            }
            if !enabled && self.enabled {
                self.discard();
            }
            self.enabled = enabled;
            self.interval = interval.max(Duration::from_secs(1));
        }

        fn map_file(&self) -> PathBuf {
            self.dir.join(format!("{}.map", self.stem))
        }

        fn meta_file(&self) -> PathBuf {
            self.dir.join(format!("{}.meta", self.stem))
        }

        /// Writes a copy if one is due, returning the copy's path. Call every frame.
        pub fn tick(&mut self, document: &Document) -> Option<PathBuf> {
            let count = document.modification_count();
            if count != self.seen {
                self.seen = count;
                self.edited = Instant::now();
            }
            if !self.enabled {
                return None;
            }
            if self.writer.as_ref().is_some_and(|(_, w)| w.is_finished()) {
                self.finish_writer();
            }
            // A document switch may keep both the same edit count and path.
            // Avoid hashing and allocating the absolute path on every frame.
            if self.generation != document.generation() || self.source != document.path {
                self.discard();
                self.generation = document.generation();
                self.source.clone_from(&document.path);
                self.stem = Self::stem_for(document);
            }
            if !document.is_modified() {
                // Saved, or never changed: nothing to recover.
                if self.written.is_some()
                    || self.writer.is_some()
                    || self.adopted.is_some()
                    || self.failed.is_some()
                {
                    self.discard();
                }
                return None;
            }
            if document.in_transaction()
                || self.writer.is_some()
                || self
                    .failed
                    .is_some_and(|at| at.elapsed() < super::MIN_RETRY)
                || self.written.is_some_and(|(at, _)| at == count)
                || self.edited.elapsed() < self.quiet
                || self
                    .written
                    .is_some_and(|(_, when)| when.elapsed() < self.interval)
            {
                return None;
            }
            // The worker owns an immutable snapshot, including the material
            // paths for this recovery location. Later edits cannot leak into it.
            let map_file = self.map_file();
            let original = document.path.clone();
            let stamp = original
                .as_deref()
                .and_then(source_stamp)
                .unwrap_or_default();
            let snapshot = document.recovery_snapshot(&map_file);
            let meta = format!(
                "path={}\nsaved={}\nsource={stamp}\npid={}\ninstance={}\nname={}\n",
                original
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                now_unix(),
                instance().0,
                instance().1,
                document
                    .path
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
            );
            let (dir, meta_file) = (self.dir.clone(), self.meta_file());
            let copy = map_file.clone();
            self.writer = Some((
                count,
                std::thread::spawn(move || {
                    // A previous attempt at registration may have failed. Never
                    // publish recovery metadata without a live instance marker.
                    register(&dir)?;
                    crate::files::write_atomic_private(&copy, snapshot())?;
                    crate::files::write_atomic_private(&meta_file, meta)
                }),
            ));
            Some(map_file)
        }

        /// Waits for the last write and reports it if it failed.
        fn finish_writer(&mut self) {
            let Some((count, writer)) = self.writer.take() else {
                return;
            };
            match writer
                .join()
                .unwrap_or_else(|_| Err(std::io::Error::other("Recovery writer stopped")))
            {
                Ok(()) => {
                    self.written = Some((count, Instant::now()));
                    self.failed = None;
                    if let Some(old) = self.adopted.take() {
                        old.discard();
                    }
                }
                Err(error) => {
                    self.failed = Some(Instant::now());
                    crate::complain!(
                        "{}",
                        crate::i18n::fill("Recovery copy failed: {}", &[&error.to_string()])
                    );
                }
            }
        }

        /// How long until [`Recovery::tick`] is worth calling, for a frontend that
        /// sleeps: `None` while there is nothing to copy.
        pub fn next_due(&self, document: &Document) -> Option<Duration> {
            if !self.enabled || !document.is_modified() {
                return None;
            }
            if self.generation != document.generation() || self.source != document.path {
                return Some(super::MIN_RETRY);
            }
            if self
                .written
                .is_some_and(|(at, _)| at == document.modification_count())
            {
                return None;
            }
            if self.writer.is_some() {
                return Some(super::MIN_RETRY);
            }
            let quiet = self.quiet.saturating_sub(self.edited.elapsed());
            let gap = self.written.map_or(Duration::ZERO, |(_, when)| {
                self.interval.saturating_sub(when.elapsed())
            });
            Some(quiet.max(gap).max(super::MIN_RETRY))
        }

        /// Removes this document's copy: it was saved, closed or its changes discarded.
        pub fn discard(&mut self) {
            if let Some((_, writer)) = self.writer.take() {
                let _ = writer.join();
            }
            self.failed = None;
            if let Some(old) = self.adopted.take() {
                old.discard();
            }
            let _ = crate::files::remove_file(&self.meta_file());
            let _ = crate::files::remove_file(&self.map_file());
            self.written = None;
        }

        /// Takes over a restored copy's files, so the next copy replaces them.
        pub fn adopt(&mut self, orphan: &Orphan) {
            if orphan.stem != self.stem || orphan.dir != self.dir {
                self.adopted = Some(orphan.clone());
            }
            // Written again as soon as editing pauses.
            self.written = None;
        }
    }

    /// A copy left by an editor that is no longer running.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Orphan {
        dir: PathBuf,
        stem: String,
        /// The map it is a copy of, `None` for an untitled map.
        pub path: Option<PathBuf>,
        /// When the copy was made, in seconds since 1970.
        pub saved: u64,
        /// Whether the map's file changed on disk after the copy was made: restoring
        /// and saving would overwrite that.
        pub file_changed: bool,
    }

    impl Orphan {
        /// The copy's map file.
        pub fn map_file(&self) -> PathBuf {
            self.dir.join(format!("{}.map", self.stem))
        }

        /// How long ago the copy was made, in whole minutes.
        pub fn minutes_ago(&self) -> u64 {
            now_unix().saturating_sub(self.saved) / 60
        }

        /// The copy as a document: where it came from, marked as having unsaved changes.
        pub fn restore(&self, bounds: crate::world::WorldBounds) -> Result<Document, String> {
            let text = crate::files::read_to_string(&self.map_file()).map_err(|e| e.to_string())?;
            Document::from_recovery(&text, &self.map_file(), self.path.clone(), bounds)
                .map_err(|e| e.to_string())
        }

        /// Deletes the copy.
        pub fn discard(&self) {
            let _ = crate::files::remove_file(&self.dir.join(format!("{}.meta", self.stem)));
            let _ = crate::files::remove_file(&self.map_file());
        }
    }

    /// The copies in `dir` whose editor is no longer running, newest first. A copy
    /// another running editor is keeping is left to it.
    pub fn orphans(dir: &Path) -> Vec<Orphan> {
        let mut found = Vec::new();
        for meta in crate::files::read_dir(dir).unwrap_or_default() {
            if meta.extension().and_then(|e| e.to_str()) != Some("meta") {
                continue;
            }
            let Some(stem) = meta.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
                continue;
            };
            let Ok(text) = crate::files::read_to_string(&meta) else {
                continue;
            };
            let field = |key: &str| {
                text.lines()
                    .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                    .unwrap_or("")
                    .to_string()
            };
            let pid: u32 = field("pid").parse().unwrap_or(0);
            if running(dir, pid, &field("instance")) {
                continue;
            }
            if !crate::files::is_file(&dir.join(format!("{stem}.map"))) {
                continue;
            }
            let saved = field("saved").parse().unwrap_or(0);
            let path = Some(field("path"))
                .filter(|p| !p.is_empty())
                .map(PathBuf::from);
            let stamp = field("source");
            let file_changed = path.as_deref().is_some_and(|path| {
                let Some(current) = source_stamp(path) else {
                    return true;
                };
                if !stamp.is_empty() {
                    return stamp != current;
                }
                // Legacy metadata has only whole seconds. A tie is ambiguous.
                current
                    .split_once(':')
                    .and_then(|(ns, _)| ns.parse::<u128>().ok())
                    .is_none_or(|ns| ns / 1_000_000_000 >= u128::from(saved))
            });
            found.push(Orphan {
                dir: dir.to_path_buf(),
                stem,
                path,
                saved,
                file_changed,
            });
        }
        found.sort_by_key(|orphan| std::cmp::Reverse(orphan.saved));
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::WorldBounds;
    use geometry_math::bbox::Bbox3d;
    use geometry_math::vec::Vec3d;
    use std::fs;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn concurrent_rotation_waits_without_losing_the_pending_revision() {
        let dir = scratch("lock-contention");
        let (mut doc, mut saver) = saved_document(&dir, 1);
        add_cube(&mut doc, 0., 8.);
        let map = doc.path.clone().unwrap();
        for n in 1..=2 {
            let path = autosave_with(&map, 1, |path| {
                assert!(saver.trigger(&doc).is_none());
                assert!(saver.retry_after.is_some());
                assert_ne!(saver.saved_revision, revision(&doc));
                fs::write(path, format!("copy {n}"))
            })
            .unwrap();
            assert!(path.rotation.is_none());
            assert_eq!(fs::read_to_string(path.path).unwrap(), format!("copy {n}"));
            saver.retry_after = None;
        }
        let path = saver.trigger(&doc).unwrap();
        assert_eq!(
            Document::open(path, WorldBounds::default())
                .unwrap()
                .brush_count(),
            1
        );
        assert!(saver.next_due(&doc).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn backup_directory_error_defers_retry_without_losing_the_pending_edit() {
        let dir = scratch(&format!("retry-io-{}", std::process::id()));
        let (mut doc, mut saver) = saved_document(&dir, 1);
        add_cube(&mut doc, 0., 8.);
        let folder = dir.join("autosave");
        fs::write(&folder, "not a directory").unwrap();
        let start = Instant::now();
        assert!(saver.poll(&doc).is_none());
        assert!(saver.writer.is_none());
        assert!(saver.retry_after.unwrap() >= start + MIN_RETRY);
        assert_ne!(saver.saved_revision, revision(&doc));

        fs::remove_file(&folder).unwrap();
        saver.retry_after = Some(Instant::now() + Duration::from_secs(60));
        assert!(saver.poll(&doc).is_none());
        assert!(saver.writer.is_none());
        assert!(!folder.exists());

        saver.retry_after = Some(Instant::now());
        assert!(saver.poll(&doc).is_none());
        let path = saver.finish().unwrap();
        assert_eq!(
            Document::open(path, WorldBounds::default())
                .unwrap()
                .brush_count(),
            1
        );
        assert_eq!(saver.saved_revision, revision(&doc));
        assert!(saver.retry_after.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn next_audit_failed_backup_write_preserves_every_existing_backup() {
        let dir = scratch("failure-preserves");
        let backups = dir.join("autosave");
        fs::create_dir_all(&backups).unwrap();
        fs::write(backups.join("test.1.map"), b"one").unwrap();
        fs::write(backups.join("test.3.map"), b"three").unwrap();
        let result = autosave_with(&dir.join("test.map"), 1, |path| {
            assert_eq!(path, backups.join("test.4.map"));
            assert_eq!(fs::read(backups.join("test.1.map")).unwrap(), b"one");
            assert_eq!(fs::read(backups.join("test.3.map")).unwrap(), b"three");
            Err(std::io::Error::other("simulated write failure"))
        });
        assert!(result.is_err());
        assert_eq!(collect_backups(&backups, "test").unwrap().len(), 2);
        assert_eq!(fs::read(backups.join("test.1.map")).unwrap(), b"one");
        assert_eq!(fs::read(backups.join("test.3.map")).unwrap(), b"three");
    }

    #[test]
    fn next_audit_single_backup_is_replaced_only_after_successful_write() {
        let dir = scratch("single-rotation");
        let (mut document, mut saver) = saved_document(&dir, 1);
        add_cube(&mut document, -16.0, 16.0);
        let first = saver.trigger(&document).unwrap();
        let original = fs::read(&first).unwrap();
        add_cube(&mut document, 0.0, 32.0);
        let second = saver.trigger(&document).unwrap();
        assert_eq!(first, second);
        assert_ne!(fs::read(&second).unwrap(), original);
        assert_eq!(
            collect_backups(&dir.join("autosave"), "test")
                .unwrap()
                .len(),
            1
        );
        let restored = Document::open(second, WorldBounds::default()).unwrap();
        assert_eq!(restored.brush_count(), 2);
    }

    #[test]
    fn a_backup_that_cannot_be_deleted_does_not_make_the_new_one_fail() {
        let dir = scratch("stuck-rotation");
        let backups = dir.join("autosave");
        let (mut document, mut saver) = saved_document(&dir, 2);
        for number in 1..=3 {
            add_cube(&mut document, 0.0, 8.0 * f64::from(number));
            saver.trigger(&document).unwrap();
        }
        // The second copy is deleted, the first is stuck: deleting a folder that holds
        // something fails on every system.
        let result = autosave_with(&dir.join("test.map"), 1, |path| {
            fs::remove_file(backups.join("test.1.map")).unwrap();
            fs::create_dir_all(backups.join("test.1.map/stuck")).unwrap();
            fs::write(path, b"new")
        })
        .unwrap();
        assert!(result.rotation.is_some());
        assert_eq!(fs::read(&result.path).unwrap(), b"new");
        assert!(!backups.join("test.2.map").exists());

        // The document counts as backed up, so the next poll writes nothing.
        let mut saver = Autosaver::with(&document, Duration::ZERO, 1);
        add_cube(&mut document, 0.0, 64.0);
        let now = revision(&document);
        assert!(saver.complete(now, Ok(result)).is_some());
        assert_eq!(saver.saved_revision, now);
        assert!(saver.retry_after.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("heron-autosave-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a scratch dir");
        dir
    }

    /// Adds one cube spanning `low..=high` on every axis and selects it.
    fn add_cube(document: &mut Document, low: f64, high: f64) {
        let world = document.world_bounds();
        let brush = map_model::shapes::create_cuboid(
            &world,
            &Bbox3d::new(Vec3d::new(low, low, low), Vec3d::new(high, high, high)),
            "material",
        )
        .expect("a cube");
        document.add_brushes(vec![brush]);
    }

    /// A clean map saved to `<dir>/test.map`, with an autosaver tracking its current revision.
    fn saved_document(dir: &Path, max_backups: usize) -> (Document, Autosaver) {
        let mut document = Document::new(WorldBounds::default());
        document
            .save_as(dir.join("test.map"))
            .expect("the map saves");
        let saver = Autosaver::with(&document, Duration::ZERO, max_backups);
        (document, saver)
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn background_backup_tracks_the_captured_map_and_waits_on_drop() {
        let dir = scratch("async-checkpoint");
        let (mut doc, mut saver) = saved_document(&dir, 2);
        add_cube(&mut doc, 0., 32.);
        let first = doc.to_map_text();
        assert!(saver.poll(&doc).is_none());
        assert!(saver.writer.is_some());
        add_cube(&mut doc, 40., 64.);
        let path = saver.finish().unwrap();
        assert_eq!(
            Document::open(path, Default::default())
                .unwrap()
                .to_map_text(),
            first
        );
        assert!(saver.next_due(&doc).is_some());
        saver.poll(&doc);
        drop(saver);
        let last = dir.join("autosave/test.2.map");
        assert_eq!(
            Document::open(last, Default::default())
                .unwrap()
                .to_map_text(),
            doc.to_map_text()
        );
    }

    #[test]
    fn switching_maps_with_equal_modification_counts_still_backs_up() {
        let (mut a, mut saver) = saved_document(&scratch("same-count-first"), 2);
        let (mut b, _) = saved_document(&scratch("same-count-second"), 2);
        add_cube(&mut a, 0., 32.);
        add_cube(&mut b, 32., 48.);
        assert_eq!(a.modification_count(), b.modification_count());
        assert!(saver.trigger(&a).is_some());
        assert!(saver.trigger(&b).is_some());
    }

    mod recovery_copies {
        use super::super::recovery::*;
        use super::*;

        /// A keeper for `document` in `dir` with no pause and no interval, so each tick
        /// with something new writes.
        fn keeper(dir: &Path, document: &Document) -> Recovery {
            Recovery::new(dir.to_path_buf(), document, true, DEFAULT_INTERVAL)
                .with_quiet(Duration::ZERO, Duration::ZERO)
        }

        fn copies(dir: &Path) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(dir)
                .unwrap()
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| !n.starts_with("instance-"))
                .collect();
            names.sort();
            names
        }

        /// A copy as an editor that crashed would have left it: its process long gone.
        fn crashed(dir: &Path, name: &str, path: Option<&Path>, text: &str, saved: u64) {
            fs::write(dir.join(format!("{name}.map")), text).unwrap();
            fs::write(
                dir.join(format!("{name}.meta")),
                format!(
                    "path={}\nsaved={saved}\npid=4000000000\ninstance=4000000000-1\nname=\n",
                    path.map(|p| p.display().to_string()).unwrap_or_default()
                ),
            )
            .unwrap();
        }

        #[test]
        fn a_changed_map_gets_a_copy_that_saving_removes_and_that_restores_whole() {
            let dir = scratch("recovery-cycle");
            let profile = dir.join("recovery");
            let (mut document, _) = saved_document(&dir, 5);
            let mut recovery = keeper(&profile, &document);
            assert!(recovery.tick(&document).is_none(), "nothing changed yet");
            add_cube(&mut document, -16.0, 16.0);
            let copy = recovery.tick(&document).expect("a copy");
            recovery.settle();
            assert_eq!(copies(&profile).len(), 2, "the map and what it is");
            assert!(recovery.tick(&document).is_none(), "nothing new since");
            // The copy is the map, with where it came from.
            let restored = Document::from_recovery(
                &fs::read_to_string(&copy).unwrap(),
                &copy,
                document.path.clone(),
                WorldBounds::default(),
            )
            .unwrap();
            assert_eq!(restored.to_map_text(), document.to_map_text());
            assert_eq!(restored.path, document.path);
            assert!(restored.is_modified(), "restored work is unsaved");
            // Not while a drag is under way.
            add_cube(&mut document, 32.0, 48.0);
            document.begin_transaction();
            assert!(recovery.tick(&document).is_none());
            document.commit_transaction();
            assert!(recovery.tick(&document).is_some());
            recovery.settle();
            // Saved: nothing to recover any more.
            document.save().unwrap();
            recovery.tick(&document);
            assert!(copies(&profile).is_empty(), "{:?}", copies(&profile));
        }

        #[test]
        fn simultaneous_untitled_documents_keep_independent_recovery_files() {
            let dir = scratch("recover-two-untitled");
            let mut first = Document::new(WorldBounds::default());
            let mut second = Document::new(WorldBounds::default());
            add_cube(&mut first, 0., 8.);
            add_cube(&mut second, 16., 24.);
            assert_eq!(first.modification_count(), second.modification_count());
            let mut a = keeper(&dir, &first);
            let mut b = keeper(&dir, &second);
            let one = a.tick(&first).unwrap();
            a.settle();
            assert!(a.next_due(&second).is_some());
            let two = b.tick(&second).unwrap();
            b.settle();
            assert_ne!(one, two);
            assert_ne!(fs::read(&one).unwrap(), fs::read(&two).unwrap());
            a.discard();
            assert!(two.exists());
            b.discard();
            assert!(copies(&dir).is_empty());
        }

        #[test]
        fn an_untitled_map_is_copied_too_and_restores_untitled() {
            let dir = scratch("recovery-untitled");
            let mut document = Document::new(WorldBounds::default());
            let mut recovery = keeper(&dir, &document);
            add_cube(&mut document, 0.0, 8.0);
            let copy = recovery.tick(&document).expect("a copy");
            recovery.settle();
            assert!(copy
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("untitled-"));
            let restored = Document::from_recovery(
                &fs::read_to_string(&copy).unwrap(),
                &copy,
                None,
                WorldBounds::default(),
            )
            .unwrap();
            assert_eq!(restored.path, None);
            assert_eq!(map_model::node::brushes(restored.tree_world()).len(), 1);
            // Closing with the changes let go removes it.
            recovery.discard();
            assert!(copies(&dir).is_empty());
        }

        #[test]
        fn source_stamp_detects_same_second_and_size_changes_and_legacy_ties() {
            let dir = scratch("stamp");
            let map = dir.join("source.map");
            fs::write(&map, "one").unwrap();
            let start = std::time::UNIX_EPOCH + Duration::from_secs(1700000000);
            let set = |t| {
                fs::OpenOptions::new()
                    .write(true)
                    .open(&map)
                    .unwrap()
                    .set_modified(t)
                    .unwrap()
            };
            set(start);
            crashed(&dir, "copy", Some(&map), "", 1700000000);
            let changed = || orphans(&dir)[0].file_changed;
            assert!(changed(), "legacy timestamp is ambiguous");
            let meta = dir.join("copy.meta");
            let stamp = super::super::recovery::source_stamp(&map).unwrap();
            fs::write(
                &meta,
                format!("{}source={stamp}\n", fs::read_to_string(&meta).unwrap()),
            )
            .unwrap();
            assert!(!changed());
            set(start + Duration::from_millis(900));
            assert!(changed());
            fs::write(&map, "longer").unwrap();
            set(start);
            assert!(changed());
        }

        #[test]
        fn copies_are_offered_only_when_their_editor_is_gone() {
            let dir = scratch("recovery-orphans");
            let map = dir.join("hall.map");
            fs::write(&map, "").unwrap();
            let mut document = Document::new(WorldBounds::default());
            add_cube(&mut document, 0.0, 8.0);
            let text = document.to_map_text();
            // An old copy of hall.map, saved again on disk since; and an untitled one.
            crashed(&dir, "hall-1", Some(&map), &text, 1);
            crashed(&dir, "untitled-2", None, &text, 2);
            // This editor's own copy is not an orphan.
            let mut recovery = keeper(&dir, &document);
            recovery.tick(&document).unwrap();
            recovery.settle();
            let found = orphans(&dir);
            assert_eq!(found.len(), 2, "{found:?}");
            assert_eq!(found[0].path, None, "newest first");
            assert_eq!(found[1].path.as_deref(), Some(map.as_path()));
            assert!(found[1].file_changed, "hall.map was written after the copy");
            assert!(!found[0].file_changed);
            let restored = found[1].restore(WorldBounds::default()).unwrap();
            assert_eq!(restored.path.as_deref(), Some(map.as_path()));
            assert_eq!(map_model::node::brushes(restored.tree_world()).len(), 1);
            // Taken over by the editor that restored it: its next copy replaces it.
            recovery.adopt(&found[1]);
            add_cube(&mut document, 16.0, 24.0);
            recovery.tick(&document).unwrap();
            recovery.settle();
            assert_eq!(
                orphans(&dir).len(),
                1,
                "only the untitled one left to offer"
            );
            found[0].discard();
            assert!(orphans(&dir).is_empty());
        }

        /// A second editor running at the same time keeps its own copies: they are not
        /// offered to this one. The parent process stands in for it.
        #[cfg(unix)]
        #[test]
        fn another_running_editors_copies_are_left_to_it() {
            let dir = scratch("recovery-other-editor");
            let other = std::os::unix::process::parent_id();
            fs::write(dir.join(format!("instance-{other}")), "other-token").unwrap();
            fs::write(dir.join("its.map"), "").unwrap();
            fs::write(
                dir.join("its.meta"),
                format!("path=\nsaved=5\npid={other}\ninstance=other-token\nname=\n"),
            )
            .unwrap();
            assert!(orphans(&dir).is_empty());
            // Once it has stopped (its mark names another run), the copy is offered.
            fs::write(dir.join(format!("instance-{other}")), "a-later-run").unwrap();
            assert_eq!(orphans(&dir).len(), 1);
        }

        #[test]
        fn adoption_survives_quiet_time_and_a_failed_metadata_write() {
            let dir = scratch("recover-retry");
            let mut original = Document::new(WorldBounds::default());
            add_cube(&mut original, 0., 8.);
            crashed(&dir, "previous", None, &original.to_map_text(), 1);
            let old = orphans(&dir).pop().unwrap();
            let document = old.restore(WorldBounds::default()).unwrap();
            let mut r = Recovery::new(dir.clone(), &document, true, DEFAULT_INTERVAL)
                .with_quiet(Duration::from_secs(60), Duration::ZERO);
            r.adopt(&old);
            assert!(r.tick(&document).is_none());
            assert!(old.map_file().exists());
            let mut r = keeper(&dir, &document);
            r.adopt(&old);
            let meta = r.fail_metadata_for_test();
            let path = r.tick(&document).unwrap();
            r.wait_for_writer_for_test();
            assert!(r.tick(&document).is_none());
            assert!(old.map_file().exists());
            fs::remove_dir(&meta).unwrap();
            std::thread::sleep(r.next_due(&document).unwrap());
            assert_eq!(r.tick(&document), Some(path.clone()));
            r.wait_for_writer_for_test();
            assert!(r.tick(&document).is_none());
            assert!(r.next_due(&document).is_none());
            assert!(path.exists() && meta.exists() && !old.map_file().exists());
        }

        #[test]
        fn turned_off_there_are_no_copies() {
            let dir = scratch("recovery-off");
            let mut document = Document::new(WorldBounds::default());
            let mut recovery = keeper(&dir, &document);
            add_cube(&mut document, 0.0, 8.0);
            recovery.tick(&document).unwrap();
            recovery.settle();
            assert_eq!(copies(&dir).len(), 2);
            recovery.set_options(false, DEFAULT_INTERVAL);
            assert!(copies(&dir).is_empty(), "turning it off removes the copy");
            add_cube(&mut document, 16.0, 24.0);
            assert!(recovery.tick(&document).is_none());
            assert!(recovery.next_due(&document).is_none());
        }

        #[test]
        fn a_copy_waits_for_editing_to_pause_and_for_the_interval() {
            let dir = scratch("recovery-timing");
            let mut document = Document::new(WorldBounds::default());
            let mut recovery = Recovery::new(dir.clone(), &document, true, DEFAULT_INTERVAL)
                .with_quiet(Duration::from_secs(60), Duration::ZERO);
            add_cube(&mut document, 0.0, 8.0);
            assert!(recovery.tick(&document).is_none(), "editing has not paused");
            let due = recovery.next_due(&document).unwrap();
            assert!(due > Duration::from_secs(50), "{due:?}");
            let mut recovery = Recovery::new(dir, &document, true, DEFAULT_INTERVAL)
                .with_quiet(Duration::ZERO, Duration::from_secs(60));
            add_cube(&mut document, 16.0, 24.0);
            assert!(recovery.tick(&document).is_some());
            recovery.settle();
            add_cube(&mut document, 32.0, 40.0);
            assert!(
                recovery.tick(&document).is_none(),
                "the interval has not passed"
            );
        }
    }

    #[test]
    fn backup_number_reads_only_real_backups() {
        assert_eq!(backup_number("test.1.map", "test"), Some(1));
        assert_eq!(backup_number("test.20.map", "test"), Some(20));
        assert_eq!(backup_number("test.map", "test"), None);
        assert_eq!(backup_number("test.0.map", "test"), None);
        assert_eq!(backup_number("test.1-crash.map", "test"), None);
        assert_eq!(backup_number("other.1.map", "test"), None);
        assert_eq!(backup_number("test.1.txt", "test"), None);
    }

    #[test]
    fn rotation_ignores_zero_padded_names() {
        let dir = scratch("rotation-ambiguous");
        let (mut doc, mut saver) = saved_document(&dir, 5);
        let folder = dir.join("autosave");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("test.01.map"), "first").unwrap();
        fs::write(folder.join("test.1.map"), "second").unwrap();
        add_cube(&mut doc, 0., 8.);
        let path = saver.trigger(&doc).unwrap();
        assert_eq!(
            fs::read_to_string(folder.join("test.01.map")).unwrap(),
            "first"
        );
        assert_eq!(
            fs::read_to_string(folder.join("test.1.map")).unwrap(),
            "second"
        );
        assert_eq!(
            Document::open(path, WorldBounds::default())
                .unwrap()
                .brush_count(),
            1
        );
    }

    #[test]
    fn nothing_is_written_before_the_interval_passes() {
        let dir = scratch("interval");
        let mut document = Document::new(WorldBounds::default());
        document.save_as(dir.join("test.map")).expect("it saves");
        let mut saver = Autosaver::with(&document, Duration::from_secs(600), MAX_BACKUPS);

        add_cube(&mut document, -16.0, 16.0);
        assert_eq!(saver.trigger(&document), None);
        assert!(!dir.join("autosave").exists());
    }

    #[test]
    fn the_next_backup_is_due_only_once_there_is_something_new() {
        let dir = scratch("due");
        let mut document = Document::new(WorldBounds::default());
        document.save_as(dir.join("test.map")).expect("it saves");
        let saver = Autosaver::with(&document, Duration::from_secs(600), MAX_BACKUPS);
        assert_eq!(
            saver.next_due(&document),
            None,
            "nothing to back up: no wake-up"
        );
        add_cube(&mut document, -16.0, 16.0);
        let due = saver
            .next_due(&document)
            .expect("an edit makes a backup due");
        assert!(
            due > Duration::from_secs(590) && due <= Duration::from_secs(600),
            "{due:?}"
        );

        let (mut document, mut saver) = saved_document(&scratch("due-now"), MAX_BACKUPS);
        add_cube(&mut document, -16.0, 16.0);
        assert_eq!(
            saver.next_due(&document),
            Some(MIN_RETRY),
            "an overdue backup is retried, never in a busy loop"
        );
        saver.trigger(&document).expect("a backup");
        assert_eq!(
            saver.next_due(&document),
            None,
            "backed up: nothing until the next edit"
        );

        let mut unsaved = Document::new(WorldBounds::default());
        let saver = Autosaver::with(&unsaved, Duration::ZERO, MAX_BACKUPS);
        add_cube(&mut unsaved, -16.0, 16.0);
        assert_eq!(
            saver.next_due(&unsaved),
            None,
            "a map with no file is never backed up"
        );
    }

    #[test]
    fn an_unchanged_map_is_not_backed_up() {
        let dir = scratch("unchanged");
        let (document, mut saver) = saved_document(&dir, MAX_BACKUPS);

        assert_eq!(saver.trigger(&document), None);
        assert!(!dir.join("autosave").exists());
    }

    #[test]
    fn a_backup_is_written_once_the_interval_has_passed() {
        let dir = scratch("write");
        let (mut document, mut saver) = saved_document(&dir, MAX_BACKUPS);

        add_cube(&mut document, -16.0, 16.0);
        let written = saver.trigger(&document).expect("a backup");
        assert_eq!(written, dir.join("autosave/test.1.map"));
        assert!(written.is_file());
    }

    #[test]
    fn a_second_backup_waits_for_another_change() {
        let dir = scratch("second");
        let (mut document, mut saver) = saved_document(&dir, MAX_BACKUPS);

        add_cube(&mut document, -16.0, 16.0);
        saver.trigger(&document).expect("the first backup");
        assert_eq!(saver.trigger(&document), None);
        assert!(!dir.join("autosave/test.2.map").exists());

        add_cube(&mut document, 0.0, 32.0);
        assert_eq!(
            saver.trigger(&document),
            Some(dir.join("autosave/test.2.map"))
        );
    }

    #[test]
    fn no_backup_while_a_drag_is_in_progress() {
        let dir = scratch("transaction");
        let (mut document, mut saver) = saved_document(&dir, MAX_BACKUPS);

        add_cube(&mut document, -16.0, 16.0);
        document.begin_transaction();
        assert_eq!(saver.trigger(&document), None);
        document.cancel_transaction();
    }

    #[test]
    fn gaps_are_compacted_and_the_new_backup_goes_last() {
        let dir = scratch("gaps");
        let autosave = dir.join("autosave");
        fs::create_dir_all(&autosave).unwrap();
        fs::write(autosave.join("test.1.map"), "one").unwrap();
        fs::write(autosave.join("test.3.map"), "three").unwrap();

        let (mut document, mut saver) = saved_document(&dir, 3);
        add_cube(&mut document, -16.0, 16.0);
        saver.trigger(&document).expect("a backup");

        assert!(autosave.join("test.1.map").is_file());
        assert!(autosave.join("test.2.map").is_file());
        assert!(autosave.join("test.3.map").is_file());
        assert_eq!(
            fs::read_to_string(autosave.join("test.1.map")).unwrap(),
            "one"
        );
        assert_eq!(
            fs::read_to_string(autosave.join("test.2.map")).unwrap(),
            "three"
        );
    }

    #[test]
    fn the_oldest_backups_are_deleted_once_the_folder_is_full() {
        let dir = scratch("thin");
        let autosave = dir.join("autosave");
        fs::create_dir_all(&autosave).unwrap();
        for number in 1..=5 {
            fs::write(
                autosave.join(format!("test.{number}.map")),
                number.to_string(),
            )
            .unwrap();
        }

        let (mut document, mut saver) = saved_document(&dir, 3);
        add_cube(&mut document, -16.0, 16.0);
        saver.trigger(&document).expect("a backup");

        // test.1, test.2, test.3 gone; test.4 and test.5 renumbered to 1 and 2; the new
        // one is test.3.
        let names: Vec<_> = fs::read_dir(&autosave)
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().file_name() != ".test.lock")
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 3);
        assert_eq!(
            fs::read_to_string(autosave.join("test.1.map")).unwrap(),
            "4"
        );
        assert_eq!(
            fs::read_to_string(autosave.join("test.2.map")).unwrap(),
            "5"
        );
        assert!(autosave.join("test.3.map").is_file());
    }

    #[test]
    fn a_crash_file_in_the_folder_is_left_alone() {
        let dir = scratch("crash");
        let autosave = dir.join("autosave");
        fs::create_dir_all(&autosave).unwrap();
        fs::write(autosave.join("test.1.map"), "one").unwrap();
        fs::write(autosave.join("test.1-crash.map"), "crash").unwrap();

        let (mut document, mut saver) = saved_document(&dir, MAX_BACKUPS);
        add_cube(&mut document, -16.0, 16.0);
        saver.trigger(&document).expect("a backup");

        assert_eq!(
            fs::read_to_string(autosave.join("test.1-crash.map")).unwrap(),
            "crash"
        );
        assert!(autosave.join("test.2.map").is_file());
    }
    #[test]
    fn provisional_text_is_not_autosaved_and_confirmed_text_is() {
        let dir = scratch("text-preview");
        let (mut document, mut saver) = saved_document(&dir, MAX_BACKUPS);
        add_cube(&mut document, -16., 16.);
        let before = document.to_map_text();
        assert!(document.begin_text_preview());
        document.update_text_preview(
            "O8",
            64.,
            16.,
            Vec3d::new(128., 0., 0.),
            &crate::grid::Grid::default(),
        );
        assert!(saver.trigger(&document).is_none());
        assert!(!dir.join("autosave").exists());
        document.cancel_text_preview();
        let backup = saver
            .trigger(&document)
            .expect("original pending edit can be backed up");
        assert_eq!(
            Document::open(backup, WorldBounds::default())
                .unwrap()
                .to_map_text(),
            before
        );
        document.begin_text_preview();
        document.update_text_preview(
            "O8",
            64.,
            16.,
            Vec3d::new(128., 0., 0.),
            &crate::grid::Grid::default(),
        );
        assert!(saver.trigger(&document).is_none());
        document.finish_text_preview("O8");
        let backup = saver
            .trigger(&document)
            .expect("confirmed text is backed up");
        assert_eq!(
            Document::open(backup, WorldBounds::default())
                .unwrap()
                .to_map_text(),
            document.to_map_text()
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn recovery_retries_failed_registration() {
    use crate::{autosave::recovery::*, document::Document, world::WorldBounds};
    use std::time::Duration;
    let tmp = std::env::temp_dir().join(format!("heron-recovery-retry-{}", std::process::id()));
    std::fs::create_dir(&tmp).unwrap();
    let folder = tmp.join("data");
    std::fs::write(&folder, b"fixture").unwrap();
    let mut d = Document::new(WorldBounds::default());
    assert!(d.set_entity_property_on(&[Document::WORLDSPAWN], "message", "changed"));
    let t = Duration::ZERO;
    let mut r = Recovery::new(folder.clone(), &d, true, t).with_quiet(t, t);
    std::fs::remove_file(&folder).unwrap();
    std::fs::create_dir(&folder).unwrap();

    let p = r.tick(&d).unwrap();
    r.settle();
    assert!(p.is_file());
    let count = orphans(&folder).len();
    let marker = folder
        .join(format!("instance-{}", std::process::id()))
        .exists();
    r.discard();
    unregister(&folder);
    std::fs::remove_dir(&folder).unwrap();
    std::fs::remove_dir(tmp).unwrap();
    assert!(marker);
    assert_eq!(count, 0);
}
