//! Git-backed map projects. Commands run without a shell and keep the index and
//! working files under Git's normal locking rules. Updates only fast-forward a clean
//! checkout; publishing commits only the paths the user reviewed.
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex, PoisonError,
    },
    time::{Duration, Instant},
};

/// The most a preview shows, and so the most a diff is read for.
const OUTPUT_LIMIT: usize = 16 * 1024 * 1024;
/// The most any other command may return: a whole map, or every path of a repository.
const DATA_LIMIT: usize = 1024 * 1024 * 1024;
const LOCAL_TIMEOUT: Duration = Duration::from_secs(45);
const NETWORK_TIMEOUT: Duration = Duration::from_secs(300);
static NEXT: AtomicU64 = AtomicU64::new(0);
pub type Result<T> = std::result::Result<T, String>;

/// A change, with both paths retained for a rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub status: String,
    pub path: PathBuf,
    pub previous_path: Option<PathBuf>,
}
impl Change {
    pub fn conflicted(&self) -> bool {
        matches!(
            self.status.as_str(),
            "DD" | "AU" | "UD" | "UA" | "DU" | "AA" | "UU"
        )
    }
}
#[derive(Clone, Debug)]
pub struct Revision {
    pub id: String,
    pub author: String,
    pub date: String,
    pub subject: String,
}
/// A branch tip captured during refresh. Full references avoid local/remote ambiguity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub reference: String,
    pub id: String,
}
impl Branch {
    pub fn is_remote(&self) -> bool {
        self.reference.starts_with("refs/remotes/")
    }
    pub fn name(&self) -> &str {
        self.reference
            .strip_prefix("refs/heads/")
            .or_else(|| self.reference.strip_prefix("refs/remotes/"))
            .unwrap_or(&self.reference)
    }
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub root: PathBuf,
    pub branch: Option<String>,
    pub branches: Vec<Branch>,
    pub head: Option<String>,
    pub remote: Option<String>,
    pub remote_url: Option<String>,
    pub push_urls: Vec<String>,
    pub signing: bool,
    pub upstream: Option<String>,
    pub incoming_revision: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub changes: Vec<Change>,
    pub maps: Vec<PathBuf>,
    pub history: Vec<Revision>,
    pub user_name: String,
    pub user_email: String,
    pub operation_in_progress: bool,
}

/// Limits and explicit execution policy for one Git worker.
#[derive(Clone, Debug)]
pub struct Options {
    pub executable: PathBuf,
    pub local_timeout: Duration,
    pub network_timeout: Duration,
    pub history_limit: usize,
    pub data_limit: usize,
    pub preview_limit: usize,
    pub reserve_bytes: u64,
    pub trusted: bool,
    pub allow_hooks: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            executable: "git".into(),
            local_timeout: LOCAL_TIMEOUT,
            network_timeout: NETWORK_TIMEOUT,
            history_limit: 40,
            data_limit: DATA_LIMIT,
            preview_limit: 256 * 1024,
            reserve_bytes: 1024 * 1024 * 1024,
            trusted: false,
            allow_hooks: true,
        }
    }
}
/// One output pipe of a running command, read on its own thread.
struct Capture {
    bytes: Arc<Mutex<Vec<u8>>>,
    /// Hears once that the pipe has closed.
    closed: mpsc::Receiver<std::result::Result<(), CaptureError>>,
}
enum CaptureError {
    Open,
    TooLarge,
    Read(String),
}
impl Capture {
    fn start(mut stream: impl Read + Send + 'static, limit: usize) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (tx, closed) = mpsc::channel();
        let sink = Arc::clone(&bytes);
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            let mut overflow = false;
            let result = loop {
                match stream.read(&mut buffer) {
                    Ok(0) if overflow => break Err(CaptureError::TooLarge),
                    Ok(0) => break Ok(()),
                    Ok(n) => {
                        let mut captured = sink.lock().unwrap_or_else(PoisonError::into_inner);
                        if captured.len() + n <= limit {
                            captured.extend_from_slice(&buffer[..n]);
                        } else {
                            overflow = true;
                        }
                    }
                    Err(e) => break Err(CaptureError::Read(e.to_string())),
                }
            };
            let _ = tx.send(result);
        });
        Self { bytes, closed }
    }
    /// What the pipe carried. With `partial`, a pipe that stays open after the command has
    /// exited counts as read.
    fn finish(self, partial: bool) -> std::result::Result<Vec<u8>, CaptureError> {
        match self.closed.recv_timeout(Duration::from_secs(2)) {
            Ok(result) => result?,
            Err(_) if partial => {}
            Err(_) => return Err(CaptureError::Open),
        }
        let mut bytes = self.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(std::mem::take(&mut *bytes))
    }
}

/// An interruptible client, shared by one window's background job.
#[derive(Clone, Default)]
pub struct Client {
    pub options: Options,
    cancelled: Arc<AtomicBool>,
}
impl Client {
    pub fn new(options: Options) -> Self {
        Self {
            options,
            ..Default::default()
        }
    }
    pub fn check_cancelled(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err("Git operation cancelled".into())
        } else {
            Ok(())
        }
    }
    fn require_trust(&self) -> Result<()> {
        if self.options.trusted {
            Ok(())
        } else {
            Err("Trust this project before running Git commands. Repository configuration can execute programs.".into())
        }
    }
    pub fn version(&self) -> Result<String> {
        self.text(&std::env::temp_dir(), &["--version"])
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
    fn output(
        &self,
        directory: &Path,
        args: &[OsString],
        timeout: Duration,
    ) -> Result<(bool, Vec<u8>, String)> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err("Git operation cancelled".into());
        }
        // Even status and diff can invoke repository-defined filters. Discovery and
        // version are the only operations permitted before explicit project trust.
        if args != strings(&["rev-parse", "--show-toplevel"]) && args != strings(&["--version"]) {
            self.require_trust()?;
        }
        let mut command = Command::new(&self.options.executable);
        command.current_dir(directory).args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "color.ui=false",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.quotePath=false",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "log.showSignature=false",
        ]);
        // Explicit publish actions use the user's commit and pre-push hooks, including LFS.
        let hooks = self.options.allow_hooks
            && args
                .first()
                .is_some_and(|arg| arg == "commit" || arg == "push");
        if !hooks {
            command.args(["-c", "core.hooksPath=/dev/null"]);
        }
        command
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_TRACE",
            "GIT_TRACE_CURL",
            "GIT_CURL_VERBOSE",
        ] {
            command.env_remove(name);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command.spawn().map_err(|e| {
            format!("Could not start Git: {e}. Install Git and make it available to the editor.")
        })?;
        let name = args
            .first()
            .map(|arg| arg.to_string_lossy().into_owned())
            .unwrap_or_default();
        let limit = if name == "diff" {
            OUTPUT_LIMIT
        } else {
            self.options.data_limit
        };
        let stdout = Capture::start(child.stdout.take().expect("piped stdout"), limit);
        let stderr = Capture::start(child.stderr.take().expect("piped stderr"), limit);
        let start = Instant::now();
        let writing = args.first().is_some_and(|arg| {
            [
                "merge", "commit", "add", "worktree", "init", "config", "remote", "branch",
                "switch",
            ]
            .iter()
            .any(|name| arg == name)
        });
        let timeout = if writing {
            self.options.network_timeout
        } else {
            timeout
        };
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            if (!writing && self.cancelled.load(Ordering::Relaxed)) || start.elapsed() > timeout {
                #[cfg(unix)]
                {
                    let _ = Command::new("/bin/kill")
                        .args(["-KILL", &format!("-{}", child.id())])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                #[cfg(windows)]
                {
                    let _ = Command::new("taskkill")
                        .args(["/PID", &child.id().to_string(), "/T", "/F"])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(if self.cancelled.load(Ordering::Relaxed) {
                    "Git operation cancelled"
                } else {
                    "Git operation timed out"
                }
                .into());
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        // A hook can leave a process behind that keeps the pipes open. Git itself has
        // finished by then, and its exit status says how the commit or push went.
        let finish = |capture: Capture, still_open: &str| {
            capture.finish(hooks).map_err(|error| match error {
                CaptureError::Open => still_open.to_string(),
                CaptureError::TooLarge => {
                    format!("git {name} returned more than {} MiB", limit / 1024 / 1024)
                }
                CaptureError::Read(error) => error,
            })
        };
        let out = finish(stdout, "Git output did not close")?;
        let error = finish(stderr, "Git error output did not close")?;
        Ok((
            status.success(),
            out,
            String::from_utf8_lossy(&error).trim().to_string(),
        ))
    }
    fn run(&self, directory: &Path, args: &[OsString], network: bool) -> Result<Vec<u8>> {
        let (ok, out, error) = self.output(
            directory,
            args,
            if network {
                self.options.network_timeout
            } else {
                self.options.local_timeout
            },
        )?;
        if ok {
            Ok(out)
        } else {
            Err(if error.is_empty() {
                String::from_utf8_lossy(&out).trim().to_string()
            } else {
                error
            })
        }
    }
    fn text(&self, directory: &Path, args: &[&str]) -> Result<String> {
        String::from_utf8(self.run(directory, &strings(args), false)?)
            .map(|s| s.trim_end_matches(['\r', '\n']).to_string())
            .map_err(|_| "Git returned a path that is not UTF-8".into())
    }
    fn optional(&self, directory: &Path, args: &[&str]) -> Option<String> {
        self.text(directory, args).ok().filter(|s| !s.is_empty())
    }
    pub fn discover(&self, path: &Path) -> Result<Project> {
        let directory = if path.is_file() {
            path.parent().ok_or("The map has no parent folder")?
        } else {
            path
        };
        let root = self.text(directory, &["rev-parse", "--show-toplevel"])?;
        let root = fs::canonicalize(root).map_err(|e| e.to_string())?;
        Ok(Project { root })
    }
    pub fn clone_project(&self, url: &str, destination: &Path) -> Result<Project> {
        validate_remote(url)?;
        let destination = if destination.is_absolute() {
            destination.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| e.to_string())?
                .join(destination)
        };
        if destination.exists() {
            return Err("Choose a new project folder; the destination already exists".into());
        }
        let parent = destination.parent().ok_or("Choose a project folder")?;
        if !parent.is_dir() {
            return Err("The parent folder does not exist".into());
        }
        let args = vec![
            "clone".into(),
            "--quiet".into(),
            "--no-recurse-submodules".into(),
            "--".into(),
            url.into(),
            destination.as_os_str().to_owned(),
        ];
        self.run(parent, &args, true)?;
        self.discover(&destination)
    }
    pub fn initialize(&self, directory: &Path, url: &str) -> Result<Project> {
        self.require_trust()?;
        if !directory.is_dir() {
            return Err("Choose an existing project folder".into());
        }
        if self.discover(directory).is_ok() {
            return Err("This folder is already inside a Git repository".into());
        }
        if !url.trim().is_empty() {
            validate_remote(url)?;
        }
        let ignore = directory.join(".gitignore");
        if fs::symlink_metadata(&ignore).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err("The project .gitignore must be a regular file".into());
        }
        let mut contents = match fs::read_to_string(&ignore) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.to_string()),
        };
        let rules = [
            "/target/",
            "/dist/",
            "**/autosave/",
            "**/.heron-brush/cache/",
            "**/.heron-brush/history/",
        ];
        let missing: Vec<_> = rules
            .into_iter()
            .filter(|rule| !contents.lines().any(|line| line == *rule))
            .collect();
        // The rules go first. A folder that cannot take them does not become a repository,
        // and the setup can be repeated.
        if !missing.is_empty() {
            if !contents.is_empty() && !contents.ends_with('\n') {
                contents.push('\n');
            }
            contents.push_str("\n# Heron Brush generated files\n");
            for rule in missing {
                contents.push_str(rule);
                contents.push('\n');
            }
            file_store::write_atomic(&ignore, contents).map_err(|e| e.to_string())?;
        }
        self.run(
            directory,
            &strings(&["init", "--quiet", "--initial-branch=main"]),
            false,
        )?;
        let project = self.discover(directory)?;
        if !url.trim().is_empty() {
            self.run(
                &project.root,
                &strings(&["remote", "add", "origin", url]),
                false,
            )?;
        }
        Ok(project)
    }
}
fn strings(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}
fn relative(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        || path.components().any(|c| c.as_os_str() == ".git")
    {
        return Err("Choose a file inside the project".into());
    }
    Ok(())
}
fn revision(id: &str) -> Result<()> {
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid revision identifier".into());
    }
    Ok(())
}
fn revision_object(id: &str, path: &Path) -> Result<String> {
    revision(id)?;
    relative(path)?;
    let path = path.to_str().ok_or("The map path is not UTF-8")?;
    // Backslashes are filename characters on Unix.
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    Ok(format!("{id}:{path}"))
}

fn tracking_counts(output: Result<String>) -> Result<(usize, usize)> {
    let output = output?;
    let mut values = output.split_whitespace();
    let invalid = "Invalid revision counts from Git";
    let mut count = || {
        values
            .next()
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or(invalid)
    };
    let result = (count()?, count()?);
    if values.next().is_some() {
        return Err(invalid.into());
    }
    Ok(result)
}

// A completed worktree add must be recorded even when a cancellation arrived
// during that write. Only this bookkeeping runs with a fresh cancel flag.
fn finish_revision_copy(
    client: &Client,
    destination: &Path,
    id: &str,
    locate: impl FnOnce(&Client) -> Result<PathBuf>,
) -> Result<()> {
    let completed = Client::new(client.options.clone());
    locate(&completed)
        .and_then(|dir| fs::write(dir.join("heron-revision-copy"), id).map_err(|e| e.to_string()))
        .map_err(|error| {
            format!(
                "Revision copy created at {} but its marker could not be saved: {error}",
                destination.display()
            )
        })
}

fn validate_remote(url: &str) -> Result<()> {
    if url.is_empty() || url.starts_with('-') || url.chars().any(char::is_control) {
        return Err("Invalid repository address".into());
    }
    if Path::new(url).is_absolute() {
        return Ok(());
    }
    if url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("ssh://")
        || url.starts_with("file://")
    {
        let parsed = reqwest::Url::parse(url).map_err(|_| "Invalid repository address")?;
        if parsed.password().is_some()
            || (matches!(parsed.scheme(), "https" | "http") && !parsed.username().is_empty())
        {
            return Err("Use Git's credential manager for authentication instead of putting credentials in the repository address".into());
        }
        return Ok(());
    }
    if let Some((host, path)) = url.split_once(':') {
        if host.contains('@') && !host.contains([' ', '/', '\\']) && !path.is_empty() {
            return Ok(());
        }
    }
    Err("Use an HTTPS or SSH repository address, or an absolute local path".into())
}
fn safe_url(url: &str) -> String {
    if let Ok(mut parsed) = reqwest::Url::parse(url) {
        if matches!(parsed.scheme(), "http" | "https") {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            return parsed.to_string();
        }
    }
    url.to_string()
}

/// The part of a [`Snapshot`] that decides whether an action may go ahead.
struct State {
    branch: Option<String>,
    head: Option<String>,
    remote: Option<String>,
    upstream: Option<String>,
    incoming_revision: Option<String>,
    ahead: usize,
    behind: usize,
    changes: Vec<Change>,
    operation_in_progress: bool,
}
impl State {
    fn unfinished(&self) -> bool {
        self.operation_in_progress || self.changes.iter().any(Change::conflicted)
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
}
impl Project {
    pub fn relative_file(&self, path: &Path) -> Result<PathBuf> {
        let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
        let path = path
            .strip_prefix(&self.root)
            .map_err(|_| "The map is outside this project")?
            .to_path_buf();
        relative(&path)?;
        Ok(path)
    }
    fn branch(&self, client: &Client) -> Option<String> {
        client
            .optional(&self.root, &["symbolic-ref", "--quiet", "HEAD"])
            .and_then(|reference| reference.strip_prefix("refs/heads/").map(str::to_owned))
    }
    /// The remote `branch` tracks, or else the one a first publish goes to.
    fn remote_of(&self, client: &Client, branch: Option<&str>) -> Option<String> {
        let root = &self.root;
        branch
            .and_then(|branch| {
                client.optional(
                    root,
                    &["config", "--get", &format!("branch.{branch}.remote")],
                )
            })
            .or_else(|| {
                client.optional(root, &["remote"]).and_then(|list| {
                    list.lines()
                        .find(|line| *line == "origin")
                        .or_else(|| list.lines().next())
                        .map(str::to_owned)
                })
            })
    }
    /// The current branch's remote, for actions that need nothing else.
    fn current_remote(&self, client: &Client) -> Result<Option<String>> {
        client.require_trust()?;
        let remote = self.remote_of(client, self.branch(client).as_deref());
        client.check_cancelled()?;
        Ok(remote)
    }
    fn state(&self, client: &Client) -> Result<State> {
        let root = &self.root;
        let branch = self.branch(client);
        let head = client.optional(root, &["rev-parse", "--verify", "HEAD"]);
        let remote = self.remote_of(client, branch.as_deref());
        let upstream = client.optional(
            root,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ],
        );
        let incoming_revision = upstream
            .as_ref()
            .and_then(|upstream| client.optional(root, &["rev-parse", "--verify", upstream]));
        let (ahead, behind) = if let Some(upstream) = &upstream {
            tracking_counts(client.text(
                root,
                &[
                    "rev-list",
                    "--left-right",
                    "--count",
                    &format!("HEAD...{upstream}"),
                ],
            ))?
        } else {
            (0, 0)
        };
        let changes = parse_status(&client.run(
            root,
            &strings(&["status", "--porcelain=v1", "-z", "--untracked-files=all"]),
            false,
        )?)?;
        let git_dir = PathBuf::from(client.text(root, &["rev-parse", "--absolute-git-dir"])?);
        let operation_in_progress = [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
        ]
        .iter()
        .any(|name| git_dir.join(name).exists());
        Ok(State {
            branch,
            head,
            remote,
            upstream,
            incoming_revision,
            ahead,
            behind,
            changes,
            operation_in_progress,
        })
    }
    /// The author name and email commits will carry, empty when not set.
    fn identity(&self, client: &Client) -> (String, String) {
        let value = |key| {
            client
                .optional(&self.root, &["config", key])
                .unwrap_or_default()
        };
        (value("user.name"), value("user.email"))
    }
    /// Everything the project page shows. Actions read only [`Self::state`].
    pub fn snapshot(&self, client: &Client, map: Option<&Path>) -> Result<Snapshot> {
        let root = &self.root;
        let State {
            branch,
            head,
            remote,
            upstream,
            incoming_revision,
            ahead,
            behind,
            changes,
            operation_in_progress,
        } = self.state(client)?;
        let remote_url = remote
            .as_ref()
            .and_then(|name| client.optional(root, &["remote", "get-url", name]))
            .map(|s| safe_url(&s));
        // Literal pathspecs are used everywhere, so filter the tracked list ourselves.
        let tracked = client.run(root, &strings(&["ls-files", "-z"]), false)?;
        let maps = map_paths(root, &tracked, &changes)?;
        drop(tracked);
        let history = if head.is_some() {
            self.history(client, map)?
        } else {
            Vec::new()
        };
        let push_urls = remote
            .as_ref()
            .and_then(|remote| {
                client.optional(root, &["remote", "get-url", "--push", "--all", remote])
            })
            .map(|urls| urls.lines().map(safe_url).collect())
            .unwrap_or_default();
        let signing = client
            .optional(root, &["config", "--bool", "commit.gpgSign"])
            .as_deref()
            == Some("true");
        let (user_name, user_email) = self.identity(client);
        Ok(Snapshot {
            root: root.clone(),
            branch,
            branches: self.branches(client)?,
            head,
            remote,
            remote_url,
            push_urls,
            signing,
            upstream,
            incoming_revision,
            ahead,
            behind,
            changes,
            maps: maps.into_iter().collect(),
            history,
            user_name,
            user_email,
            operation_in_progress,
        })
    }
    pub fn history(&self, client: &Client, map: Option<&Path>) -> Result<Vec<Revision>> {
        let limit = format!(
            "--max-count={}",
            client.options.history_limit.clamp(1, 1000)
        );
        let mut args = strings(&[
            "log",
            "--all",
            &limit,
            "--format=%H%x00%an%x00%ai%x00%s%x00",
        ]);
        if let Some(map) = map {
            relative(map)?;
            args.push("--".into());
            args.push(map.as_os_str().to_owned());
        }
        let out = client.run(&self.root, &args, false)?;
        let out = String::from_utf8(out).map_err(|_| "Git history is not UTF-8")?;
        let parts: Vec<_> = out.split('\0').collect();
        let mut result = Vec::new();
        for fields in parts.as_chunks::<4>().0 {
            let id = fields[0].trim_start_matches(['\n', '\r']);
            revision(id)?;
            result.push(Revision {
                id: id.into(),
                author: fields[1].into(),
                date: fields[2].into(),
                subject: fields[3].into(),
            });
        }
        Ok(result)
    }
    /// Read both namespaces in one command, excluding symbolic remote HEAD aliases.
    pub fn branches(&self, client: &Client) -> Result<Vec<Branch>> {
        let text = client.text(
            &self.root,
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname)%00%(objectname)%00%(symref)",
                "refs/heads/",
                "refs/remotes/",
            ],
        )?;
        let mut branches = Vec::new();
        for line in text.lines() {
            let fields: Vec<_> = line.split('\0').collect();
            if let [reference, id, symbolic] = fields.as_slice() {
                if !symbolic.is_empty() {
                    continue;
                }
                revision(id)?;
                branches.push(Branch {
                    reference: (*reference).into(),
                    id: (*id).into(),
                });
            } else {
                return Err("Git returned an invalid branch list".into());
            }
        }
        Ok(branches)
    }
    /// Switch a clean checkout, optionally creating a new local branch at the selected tip.
    /// Remote sources always require a new local tracking branch. Never reset existing refs.
    pub fn switch_branch(
        &self,
        client: &Client,
        target: &Branch,
        new_name: Option<&str>,
        map: Option<&Path>,
    ) -> Result<()> {
        self.clean(client)?;
        let branches = self.branches(client)?;
        if !branches.contains(target) {
            return Err("The selected branch changed or disappeared; refresh and try again".into());
        }
        if let Some(name) = new_name {
            // Full ref validation avoids expansion of @{-1} and revision expressions.
            if name.is_empty() || name.starts_with('-') || name == "HEAD" {
                return Err("Enter a valid new branch name".into());
            }
            let reference = format!("refs/heads/{name}");
            client
                .text(&self.root, &["check-ref-format", &reference])
                .map_err(|error| {
                    if error.is_empty() {
                        "Enter a valid new branch name".to_owned()
                    } else {
                        error
                    }
                })?;
            if branches.iter().any(|b| b.reference == reference) {
                return Err("A local branch with this name already exists".into());
            }
        } else if target.is_remote() {
            return Err("Enter a new local branch name to track this remote branch".into());
        }
        if let Some(map) = map {
            let source = self.file_at(client, &target.id, map).map_err(|error| {
                format!("The open map is unavailable in this branch. Open another map before switching. {error}")
            })?;
            map_model::io::map_reader::read_map(&source, None)
                .map_err(|error| format!("The map in the selected branch is invalid: {error}"))?;
        }
        // A refresh can become stale while a large map is being parsed.
        let tip = client.text(&self.root, &["rev-parse", "--verify", &target.reference])?;
        if tip != target.id {
            return Err("The selected branch changed; refresh and try again".into());
        }
        let mut args = strings(&[
            "switch",
            "--no-guess",
            "--no-overwrite-ignore",
            "--no-recurse-submodules",
        ]);
        if let Some(name) = new_name {
            args.extend(strings(&["--create", name]));
            if target.is_remote() {
                args.extend(strings(&["--track=direct", "--", &target.reference]));
            } else {
                args.extend(strings(&["--no-track", "--", &target.id]));
            }
        } else {
            args.extend(strings(&["--", target.name()]));
        }
        client.run(&self.root, &args, false)?;
        Ok(())
    }
    pub fn configure_identity(&self, client: &Client, name: &str, email: &str) -> Result<()> {
        if name.trim().is_empty()
            || email.trim().is_empty()
            || name.contains(['\0', '\n', '\r'])
            || email.contains(['\0', '\n', '\r'])
        {
            return Err("Enter your Git author name and email".into());
        }
        client.run(
            &self.root,
            &strings(&["config", "--local", "user.name", name.trim()]),
            false,
        )?;
        client.run(
            &self.root,
            &strings(&["config", "--local", "user.email", email.trim()]),
            false,
        )?;
        Ok(())
    }
    fn clean(&self, client: &Client) -> Result<State> {
        let state = self.state(client)?;
        if state.unfinished() {
            return Err(
                "Finish the existing merge or rebase before changing branches or synchronizing"
                    .into(),
            );
        }
        if !state.changes.is_empty() {
            return Err("Commit or set aside the project's local changes before changing branches or updating".into());
        }
        if state.branch.is_none() {
            return Err(
                "This is a historical checkout. Open the original project to publish or update."
                    .into(),
            );
        }
        Ok(state)
    }
    /// Checks the name and the address of the remote an action is about to use.
    fn checked_remote(&self, client: &Client, remote: Option<String>) -> Result<String> {
        let name = remote.ok_or("Connect this project to a remote repository first")?;
        if name.starts_with('-') || name.chars().any(char::is_control) {
            return Err("Invalid remote name".into());
        }
        let url = client.text(&self.root, &["remote", "get-url", &name])?;
        validate_remote(&url)?;
        Ok(name)
    }
    pub fn configure_remote(&self, client: &Client, url: &str) -> Result<()> {
        validate_remote(url)?;
        let remote = self.current_remote(client)?;
        let name = remote.as_deref().unwrap_or("origin");
        if name.starts_with('-') || name.chars().any(char::is_control) {
            return Err("Invalid remote name".into());
        }
        let args = if remote.is_some() {
            vec!["remote", "set-url", name, url]
        } else {
            vec!["remote", "add", name, url]
        };
        client.run(&self.root, &strings(&args), false)?;
        Ok(())
    }
    pub fn fetch(&self, client: &Client) -> Result<()> {
        let remote = self.current_remote(client)?;
        self.fetch_from(client, remote)
    }
    fn fetch_from(&self, client: &Client, remote: Option<String>) -> Result<()> {
        let remote = self.checked_remote(client, remote)?;
        client.run(
            &self.root,
            &strings(&["fetch", "--prune", "--quiet", &remote]),
            true,
        )?;
        Ok(())
    }
    pub fn update(&self, client: &Client) -> Result<bool> {
        self.update_map(client, None)
    }
    /// Check that the open map can still be loaded before changing the working tree.
    pub fn update_map(&self, client: &Client, map: Option<&Path>) -> Result<bool> {
        let before = self.clean(client)?;
        self.fetch_from(client, before.remote.clone())?;
        let state = self.clean(client)?;
        if state.head != before.head || state.branch != before.branch {
            return Err(
                "The local branch changed during synchronization; refresh and try again".into(),
            );
        }
        let _upstream = state.upstream.as_ref().ok_or(
            "This branch has no upstream. Publish it first or configure its tracking branch.",
        )?;
        if state.behind == 0 {
            return Ok(false);
        }
        if state.ahead > 0 {
            return Err("Local and remote revisions have diverged. Both histories are preserved; compare them before merging.".into());
        }
        if let Some(map) = map {
            let incoming = state
                .incoming_revision
                .as_deref()
                .ok_or("The incoming revision is unavailable")?;
            let source = self.file_at(client, incoming, map).map_err(|error| {
                format!(
                    "The incoming map cannot be opened. Open another map before updating. {error}"
                )
            })?;
            map_model::io::map_reader::read_map(&source, None)
                .map_err(|error| format!("The incoming map is invalid: {error}"))?;
        }
        client.run(
            &self.root,
            &strings(&[
                "merge",
                "--ff-only",
                "--no-overwrite-ignore",
                "--no-edit",
                state
                    .incoming_revision
                    .as_deref()
                    .ok_or("Missing incoming revision")?,
            ]),
            false,
        )?;
        Ok(true)
    }
    pub fn commit(&self, client: &Client, paths: &[PathBuf], message: &str) -> Result<String> {
        if message.trim().is_empty() || message.contains('\0') {
            return Err("Enter a commit message".into());
        }
        if paths.is_empty() {
            return Err("Select the files to publish".into());
        }
        let state = self.state(client)?;
        if state.unfinished() {
            return Err("Resolve the existing conflicts before committing".into());
        }
        let (user_name, user_email) = self.identity(client);
        if user_name.is_empty() || user_email.is_empty() {
            return Err("Set your Git author name and email first".into());
        }
        let (selected, stage) = reviewed_paths(&self.root, &state.changes, paths)?;
        let mut add = strings(&["add", "-A", "--"]);
        add.extend(stage.iter().map(|path| path.as_os_str().to_owned()));
        if !stage.is_empty() {
            client.run(&self.root, &add, false)?;
        }
        let mut commit = strings(&["commit", "--only", "-m", message, "--"]);
        commit.extend(selected.iter().map(|path| path.as_os_str().to_owned()));
        client.run(&self.root, &commit, false)?;
        {
            let mut completed = client.clone();
            completed.cancelled = Arc::default();
            completed.text(&self.root, &["rev-parse", "HEAD"])
        }
    }
    pub fn push(&self, client: &Client) -> Result<()> {
        let state = self.state(client)?;
        if state.unfinished() {
            return Err("Finish the existing merge or rebase before publishing".into());
        }
        let branch = state
            .branch
            .as_deref()
            .ok_or("Choose a branch before publishing")?;
        let remote = self.checked_remote(client, state.remote)?;
        for url in client
            .text(
                &self.root,
                &["remote", "get-url", "--push", "--all", &remote],
            )?
            .lines()
        {
            validate_remote(url)?;
        }
        // An explicit refspec avoids a user's push.default=matching sending other branches.
        let merge = client
            .optional(
                &self.root,
                &["config", "--get", &format!("branch.{branch}.merge")],
            )
            .filter(|s| s.starts_with("refs/heads/"))
            .unwrap_or_else(|| format!("refs/heads/{branch}"));
        client.run(
            &self.root,
            &strings(&[
                "push",
                "--porcelain",
                "--set-upstream",
                &remote,
                &format!("HEAD:{merge}"),
            ]),
            true,
        )?;
        Ok(())
    }
    pub fn file_at(&self, client: &Client, id: &str, path: &Path) -> Result<String> {
        let object = revision_object(id, path)?;
        let bytes = client.run(&self.root, &strings(&["show", &object]), false)?;
        String::from_utf8(bytes).map_err(|_| "The selected revision is not a text map".into())
    }
    pub fn revision_copy(
        &self,
        client: &Client,
        id: &str,
        path: &Path,
        parent: &Path,
    ) -> Result<PathBuf> {
        revision(id)?;
        relative(path)?;
        let _ = self.file_at(client, id, path)?;
        if !parent.is_dir() {
            return Err("Choose an existing folder for the revision copy".into());
        }
        let name = self.root.file_name().unwrap_or_default().to_string_lossy();
        let destination = parent.join(format!(
            "{name}-{}-{}",
            &id[..8],
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if destination.exists() {
            return Err("The revision copy folder already exists".into());
        }
        let needed = self.revision_size(client, id)?;
        check_space(
            available_space(parent)?,
            needed,
            client.options.reserve_bytes,
        )?;
        client.run(
            &self.root,
            &[
                "worktree".into(),
                "add".into(),
                "--detach".into(),
                "--".into(),
                destination.as_os_str().to_owned(),
                id.into(),
            ],
            false,
        )?;
        finish_revision_copy(client, &destination, id, |completed| {
            let copy = completed.discover(&destination)?;
            completed
                .text(&copy.root, &["rev-parse", "--absolute-git-dir"])
                .map(PathBuf::from)
        })?;
        Ok(destination.join(path))
    }
    pub fn revision_size(&self, client: &Client, id: &str) -> Result<u64> {
        revision(id)?;
        let out = client.run(&self.root, &strings(&["ls-tree", "-rlz", id]), false)?;
        out.split(|b| *b == 0)
            .filter(|b| !b.is_empty())
            .try_fold(0u64, |sum, entry| {
                let header = entry.split(|b| *b == b'\t').next().unwrap_or_default();
                let size = String::from_utf8_lossy(header)
                    .split_whitespace()
                    .nth(3)
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                // Allow checkout/filter expansion and filesystem allocation overhead.
                sum.checked_add(size.saturating_mul(2).max(4096))
                    .ok_or("Revision is too large".into())
            })
    }
    pub fn remove_revision_copy(&self, client: &Client, path: &Path) -> Result<()> {
        let copy = client.discover(path)?;
        if copy.root == self.root {
            return Err("Cannot remove the current project".into());
        }
        let common = |p: &Project| -> Result<PathBuf> {
            let dir = client.text(&p.root, &["rev-parse", "--git-common-dir"])?;
            fs::canonicalize(p.root.join(dir)).map_err(|e| e.to_string())
        };
        if common(self)? != common(&copy)?
            || client
                .optional(&copy.root, &["symbolic-ref", "--quiet", "HEAD"])
                .is_some()
        {
            return Err("Choose a detached revision copy of this project".into());
        }
        let git_dir = client.text(&copy.root, &["rev-parse", "--absolute-git-dir"])?;
        let initial = fs::read_to_string(Path::new(&git_dir).join("heron-revision-copy"))
            .map_err(|_| "Only revision copies created by Heron can be removed here")?;
        if client.text(&copy.root, &["rev-parse", "HEAD"])? != initial {
            return Err("The revision copy contains local commits; it will not be removed".into());
        }
        let status = client.run(
            &copy.root,
            &strings(&[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored",
            ]),
            false,
        )?;
        if !status.is_empty() {
            return Err(
                "The revision copy has local or ignored files; it will not be removed".into(),
            );
        }
        client.run(
            &self.root,
            &[
                "worktree".into(),
                "remove".into(),
                "--".into(),
                copy.root.into_os_string(),
            ],
            false,
        )?;
        Ok(())
    }
    pub fn configure_push_url(&self, client: &Client, url: &str) -> Result<()> {
        validate_remote(url)?;
        let remote = self.current_remote(client)?;
        let remote = self.checked_remote(client, remote)?;
        client.run(
            &self.root,
            &strings(&["remote", "set-url", "--push", &remote, url]),
            false,
        )?;
        Ok(())
    }
    pub fn configure_map_merge(&self, client: &Client, executable: &Path) -> Result<()> {
        client.require_trust()?;
        let exe = executable
            .to_str()
            .ok_or("The executable path must be UTF-8")?;
        if !executable.is_absolute() || exe.chars().any(char::is_control) || exe.contains('%') {
            return Err("Invalid merge driver executable".into());
        }
        let info = client.text(&self.root, &["rev-parse", "--git-path", "info/attributes"])?;
        let path = self.root.join(info);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err("Git attributes must be a regular file".into());
        }
        let mut attributes = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.to_string()),
        };
        let driver = format!(
            "'{}' --merge-map \"%O\" \"%A\" \"%B\"",
            exe.replace('\'', "'\\''")
        );
        client.run(
            &self.root,
            &strings(&[
                "config",
                "--local",
                "merge.heron-map.name",
                "Heron map merge",
            ]),
            false,
        )?;
        client.run(
            &self.root,
            &strings(&["config", "--local", "merge.heron-map.driver", &driver]),
            false,
        )?;
        if !attributes
            .lines()
            .any(|line| line == "*.map merge=heron-map")
        {
            attributes.push_str("\n*.map merge=heron-map\n");
            fs::create_dir_all(path.parent().ok_or("Invalid Git attributes path")?)
                .map_err(|e| e.to_string())?;
            file_store::write_atomic(&path, attributes).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    pub fn configure_upstream(&self, client: &Client, upstream: &str) -> Result<()> {
        if upstream.is_empty()
            || upstream.starts_with('-')
            || upstream.chars().any(char::is_control)
        {
            return Err("Invalid upstream branch".into());
        }
        client.run(
            &self.root,
            &strings(&["branch", "--set-upstream-to", upstream]),
            false,
        )?;
        Ok(())
    }
    pub fn configure_signing(&self, client: &Client, enabled: bool) -> Result<()> {
        client.run(
            &self.root,
            &strings(&[
                "config",
                "--local",
                "commit.gpgSign",
                if enabled { "true" } else { "false" },
            ]),
            false,
        )?;
        Ok(())
    }
    pub fn diff(&self, client: &Client, path: &Path) -> Result<String> {
        relative(path)?;
        let head = client.optional(&self.root, &["rev-parse", "--verify", "HEAD"]);
        let status = client.run(
            &self.root,
            &[
                "status".into(),
                "--porcelain=v1".into(),
                "-z".into(),
                "--".into(),
                path.as_os_str().to_owned(),
            ],
            false,
        )?;
        let untracked = parse_status(&status)?
            .iter()
            .any(|c| c.path == path && c.status == "??");
        let mut args = strings(&["diff", "--no-ext-diff", "--no-textconv"]);
        if untracked || (head.is_none() && self.root.join(path).is_file()) {
            args.extend(strings(&["--no-index", "--", "/dev/null"]));
            args.push(path.as_os_str().to_owned());
            let (ok, out, error) =
                client.output(&self.root, &args, client.options.local_timeout)?;
            if !ok && !error.is_empty() {
                return Err(error);
            }
            return Ok(preview_text(&out, client.options.preview_limit));
        }
        args.push(if head.is_some() {
            "HEAD".into()
        } else {
            "--cached".into()
        });
        args.push("--".into());
        args.push(path.as_os_str().to_owned());
        let bytes = client.run(&self.root, &args, false)?;
        Ok(preview_text(&bytes, client.options.preview_limit))
    }
}

/// Keep only map candidates in the ordered set. Asset-heavy projects can
/// contain many thousands of unrelated tracked paths.
fn map_paths(root: &Path, tracked: &[u8], changes: &[Change]) -> Result<BTreeSet<PathBuf>> {
    let mut maps = BTreeSet::new();
    let mut include = |path: &Path| {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("map"))
        {
            maps.insert(path.to_owned());
        }
    };
    for bytes in tracked.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let path = std::str::from_utf8(bytes).map_err(|_| "A project filename is not UTF-8")?;
        include(Path::new(path));
    }
    for change in changes {
        include(&change.path);
    }
    maps.retain(|path| root.join(path).is_file());
    Ok(maps)
}

fn reviewed_paths<'a>(
    root: &Path,
    changes: &'a [Change],
    paths: &'a [PathBuf],
) -> Result<(BTreeSet<&'a Path>, BTreeSet<&'a Path>)> {
    let by_path: std::collections::HashMap<_, _> = changes
        .iter()
        .map(|change| (change.path.as_path(), change))
        .collect();
    let mut selected: BTreeSet<_> = paths.iter().map(PathBuf::as_path).collect();
    let mut stage = BTreeSet::new();
    let mut removed = Vec::new();
    for path in &selected {
        relative(path)?;
        let change = by_path
            .get(path)
            .ok_or("The reviewed changes are out of date; refresh the file list")?;
        if change
            .status
            .as_bytes()
            .get(1)
            .is_some_and(|status| *status != b' ')
        {
            stage.insert(*path);
        }
        // A copy has a source too, but that source is never removed.
        if let Some(old) = change
            .previous_path
            .as_deref()
            .filter(|_| change.status.contains('R'))
        {
            if !selected.contains(old) && root.join(old).symlink_metadata().is_ok() {
                return Err(format!("The original path {} exists again. Review and select it too before committing this rename.",old.display()));
            }
            removed.push(old);
        }
    }
    selected.extend(removed);
    Ok((selected, stage))
}

fn parse_status(bytes: &[u8]) -> Result<Vec<Change>> {
    let mut fields = bytes.split(|b| *b == 0).filter(|s| !s.is_empty());
    let mut result = Vec::new();
    while let Some(entry) = fields.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            return Err("Invalid Git status response".into());
        }
        let status =
            String::from_utf8(entry[..2].to_vec()).map_err(|_| "Invalid Git file status")?;
        let path = PathBuf::from(
            String::from_utf8(entry[3..].to_vec())
                .map_err(|_| "A project filename is not UTF-8")?,
        );
        relative(&path)?;
        let renamed = entry[..2].contains(&b'R') || entry[..2].contains(&b'C');
        let previous_path = if renamed {
            let old = fields.next().ok_or("A renamed file has no original path")?;
            let old = PathBuf::from(
                String::from_utf8(old.to_vec()).map_err(|_| "A project filename is not UTF-8")?,
            );
            relative(&old)?;
            Some(old)
        } else {
            None
        };
        result.push(Change {
            status,
            path,
            previous_path,
        });
    }
    Ok(result)
}

#[cfg(test)]
#[path = "git_project_tests.rs"]
mod tests;

fn preview_text(bytes: &[u8], limit: usize) -> String {
    let limit = limit.clamp(1024, OUTPUT_LIMIT);
    let mut prefix = &bytes[..bytes.len().min(limit)];
    if bytes.len() > limit {
        if let Err(error) = std::str::from_utf8(prefix) {
            if error.error_len().is_none() {
                prefix = &prefix[..error.valid_up_to()];
            }
        }
    }
    let mut text = String::from_utf8_lossy(prefix).into_owned();
    if bytes.len() > limit {
        text.push_str("\n… Preview truncated; the complete file will be committed.\n");
    }
    text
}
fn check_space(available: u64, needed: u64, reserve: u64) -> Result<()> {
    if available < needed.saturating_add(reserve) {
        Err(format!(
            "Not enough disk space for the full revision copy and reserve ({} MiB required)",
            needed.saturating_add(reserve) / 1024 / 1024
        ))
    } else {
        Ok(())
    }
}
#[cfg(unix)]
fn available_space(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated and info points to writable storage.
    if unsafe { libc::statvfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // SAFETY: successful statvfs initialized info.
    let info = unsafe { info.assume_init() };
    // statvfs field widths vary across Unix targets.
    fn bytes(blocks: impl Into<u64>, block_size: impl Into<u64>) -> u64 {
        blocks.into().saturating_mul(block_size.into())
    }
    Ok(bytes(info.f_bavail, info.f_frsize))
}
#[cfg(windows)]
fn available_space(path: &Path) -> Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            path: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0;
    // SAFETY: path is terminated; available is writable; optional outputs may be null.
    if unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(available)
}
