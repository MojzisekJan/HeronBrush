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
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const OUTPUT_LIMIT: usize = 16 * 1024 * 1024;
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
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub root: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub remote: Option<String>,
    pub remote_url: Option<String>,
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

/// An interruptible client, shared by one window's background job.
#[derive(Clone, Default)]
pub struct Client {
    cancelled: Arc<AtomicBool>,
}
impl Client {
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
        let mut command = Command::new("git");
        command.current_dir(directory).args([
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "color.ui=false",
            "-c",
            "core.quotePath=false",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "log.showSignature=false",
        ]);
        // Explicit publish actions use the user's commit and pre-push hooks, including LFS.
        if !args
            .first()
            .is_some_and(|arg| arg == "commit" || arg == "push")
        {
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
        fn read(
            mut stream: impl Read + Send + 'static,
        ) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut captured = Vec::new();
                let mut buffer = [0u8; 8192];
                let mut overflow = false;
                let result = loop {
                    match stream.read(&mut buffer) {
                        Ok(0) => {
                            break if overflow {
                                Err(std::io::Error::other("Git output is too large to display"))
                            } else {
                                Ok(captured)
                            }
                        }
                        Ok(n) => {
                            if captured.len() + n <= OUTPUT_LIMIT {
                                captured.extend_from_slice(&buffer[..n]);
                            } else {
                                overflow = true;
                            }
                        }
                        Err(e) => break Err(e),
                    }
                };
                let _ = tx.send(result);
            });
            rx
        }
        let stdout = read(child.stdout.take().expect("piped stdout"));
        let stderr = read(child.stderr.take().expect("piped stderr"));
        let start = Instant::now();
        let writing = args.first().is_some_and(|arg| {
            [
                "merge", "commit", "add", "worktree", "init", "config", "remote",
            ]
            .iter()
            .any(|name| arg == name)
        });
        let timeout = if writing { NETWORK_TIMEOUT } else { timeout };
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
            std::thread::sleep(Duration::from_millis(20));
        };
        let out = stdout
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "Git output did not close")?
            .map_err(|e| e.to_string())?;
        let error = stderr
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "Git error output did not close")?
            .map_err(|e| e.to_string())?;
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
                NETWORK_TIMEOUT
            } else {
                LOCAL_TIMEOUT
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
        self.discover(destination)
    }
    pub fn initialize(&self, directory: &Path, url: &str) -> Result<Project> {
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
        let ignore = project.root.join(".gitignore");
        let rules = [
            "/target/",
            "/dist/",
            "**/autosave/",
            "**/.heron-brush/cache/",
            "**/.heron-brush/history/",
        ];
        if !contents.is_empty() && !contents.ends_with('\n') {
            contents.push('\n');
        }
        contents.push_str("\n# Heron Brush generated files\n");
        for rule in rules {
            if !contents.lines().any(|line| line == rule) {
                contents.push_str(rule);
                contents.push('\n');
            }
        }
        fs::write(ignore, contents).map_err(|e| e.to_string())?;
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
    pub fn snapshot(&self, client: &Client, map: Option<&Path>) -> Result<Snapshot> {
        let root = &self.root;
        let branch = client.optional(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]);
        let head = client.optional(root, &["rev-parse", "--verify", "HEAD"]);
        let remote = branch
            .as_ref()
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
            });
        let remote_url = remote
            .as_ref()
            .and_then(|name| client.optional(root, &["remote", "get-url", name]))
            .map(|s| safe_url(&s));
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
        let (ahead, behind) = upstream
            .as_ref()
            .and_then(|upstream| {
                client.optional(
                    root,
                    &[
                        "rev-list",
                        "--left-right",
                        "--count",
                        &format!("HEAD...{upstream}"),
                    ],
                )
            })
            .and_then(|s| {
                let mut numbers = s.split_whitespace();
                Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
            })
            .unwrap_or((0, 0));
        let changes = parse_status(&client.run(
            root,
            &strings(&["status", "--porcelain=v1", "-z", "--untracked-files=all"]),
            false,
        )?)?;
        // Literal pathspecs are used everywhere, so filter the tracked list ourselves.
        let mut maps: BTreeSet<PathBuf> = client
            .run(root, &strings(&["ls-files", "-z"]), false)?
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| {
                String::from_utf8(s.to_vec())
                    .map(PathBuf::from)
                    .map_err(|_| "A project filename is not UTF-8".to_string())
            })
            .collect::<Result<_>>()?;
        maps.extend(changes.iter().map(|change| change.path.clone()));
        maps.retain(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("map"))
                && root.join(path).is_file()
        });
        let history = if head.is_some() {
            self.history(client, map)?
        } else {
            Vec::new()
        };
        let operation_in_progress = [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
        ]
        .iter()
        .any(|name| {
            client
                .optional(root, &["rev-parse", "--git-path", name])
                .is_some_and(|path| {
                    let path = PathBuf::from(path);
                    if path.is_absolute() {
                        path.exists()
                    } else {
                        root.join(path).exists()
                    }
                })
        });
        Ok(Snapshot {
            root: root.clone(),
            branch,
            head,
            remote,
            remote_url,
            upstream,
            incoming_revision,
            ahead,
            behind,
            changes,
            maps: maps.into_iter().collect(),
            history,
            user_name: client
                .optional(root, &["config", "user.name"])
                .unwrap_or_default(),
            user_email: client
                .optional(root, &["config", "user.email"])
                .unwrap_or_default(),
            operation_in_progress,
        })
    }
    pub fn history(&self, client: &Client, map: Option<&Path>) -> Result<Vec<Revision>> {
        let mut args = strings(&[
            "log",
            "--all",
            "--max-count=40",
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
    fn clean(&self, client: &Client) -> Result<Snapshot> {
        let state = self.snapshot(client, None)?;
        if state.operation_in_progress || state.changes.iter().any(Change::conflicted) {
            return Err("Finish the existing merge or rebase before synchronizing".into());
        }
        if !state.changes.is_empty() {
            return Err("Commit or set aside the project's local changes before updating".into());
        }
        if state.branch.is_none() {
            return Err(
                "This is a historical checkout. Open the original project to publish or update."
                    .into(),
            );
        }
        Ok(state)
    }
    fn remote(&self, client: &Client, state: &Snapshot) -> Result<String> {
        let name = state
            .remote
            .clone()
            .ok_or("Connect this project to a remote repository first")?;
        if name.starts_with('-') || name.chars().any(char::is_control) {
            return Err("Invalid remote name".into());
        }
        let url = client.text(&self.root, &["remote", "get-url", &name])?;
        validate_remote(&url)?;
        Ok(name)
    }
    pub fn configure_remote(&self, client: &Client, url: &str) -> Result<()> {
        validate_remote(url)?;
        let state = self.snapshot(client, None)?;
        let name = state.remote.as_deref().unwrap_or("origin");
        if name.starts_with('-') || name.chars().any(char::is_control) {
            return Err("Invalid remote name".into());
        }
        let args = if state.remote.is_some() {
            vec!["remote", "set-url", name, url]
        } else {
            vec!["remote", "add", name, url]
        };
        client.run(&self.root, &strings(&args), false)?;
        Ok(())
    }
    pub fn fetch(&self, client: &Client) -> Result<()> {
        let state = self.snapshot(client, None)?;
        let remote = self.remote(client, &state)?;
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
        self.fetch(client)?;
        let state = self.clean(client)?;
        if state.head != before.head || state.branch != before.branch {
            return Err(
                "The local branch changed during synchronization; refresh and try again".into(),
            );
        }
        let upstream = state.upstream.ok_or(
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
            &strings(&["merge", "--ff-only", "--no-edit", &upstream]),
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
        let state = self.snapshot(client, None)?;
        if state.operation_in_progress || state.changes.iter().any(Change::conflicted) {
            return Err("Resolve the existing conflicts before committing".into());
        }
        if state.user_name.is_empty() || state.user_email.is_empty() {
            return Err("Set your Git author name and email first".into());
        }
        let mut selected = BTreeSet::new();
        let mut stage = BTreeSet::new();
        for path in paths {
            relative(path)?;
            let change = state
                .changes
                .iter()
                .find(|change| change.path == *path)
                .ok_or("The reviewed changes are out of date; refresh the file list")?;
            selected.insert(path.clone());
            // A rename or deletion already staged has no old entry left to add.
            if change
                .status
                .as_bytes()
                .get(1)
                .is_some_and(|status| *status != b' ')
            {
                stage.insert(path.clone());
            }
            if let Some(old) = &change.previous_path {
                selected.insert(old.clone());
            }
        }
        let mut add = strings(&["add", "-A", "--"]);
        add.extend(stage.iter().map(|path| path.as_os_str().to_owned()));
        if !stage.is_empty() {
            client.run(&self.root, &add, false)?;
        }
        let mut commit = strings(&["commit", "--only", "-m", message, "--"]);
        commit.extend(selected.iter().map(|path| path.as_os_str().to_owned()));
        client.run(&self.root, &commit, false)?;
        Client::default().text(&self.root, &["rev-parse", "HEAD"])
    }
    pub fn push(&self, client: &Client) -> Result<()> {
        let state = self.snapshot(client, None)?;
        if state.operation_in_progress || state.changes.iter().any(Change::conflicted) {
            return Err("Finish the existing merge or rebase before publishing".into());
        }
        let branch = state
            .branch
            .as_deref()
            .ok_or("Choose a branch before publishing")?;
        let remote = self.remote(client, &state)?;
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
        revision(id)?;
        relative(path)?;
        let object = format!(
            "{id}:{}",
            path.to_str()
                .ok_or("The map path is not UTF-8")?
                .replace('\\', "/")
        );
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
        Ok(destination.join(path))
    }
    pub fn diff(&self, client: &Client, path: &Path) -> Result<String> {
        relative(path)?;
        let state = self.snapshot(client, None)?;
        let untracked = state
            .changes
            .iter()
            .any(|change| change.path == path && change.status == "??");
        let mut args = strings(&["diff", "--no-ext-diff", "--no-textconv"]);
        if untracked {
            args.extend(strings(&["--no-index", "--", "/dev/null"]));
            args.push(path.as_os_str().to_owned());
            let (ok, out, error) = client.output(&self.root, &args, LOCAL_TIMEOUT)?;
            if !ok && !error.is_empty() {
                return Err(error);
            }
            return Ok(String::from_utf8_lossy(&out).into_owned());
        }
        args.push(if state.head.is_some() {
            "HEAD".into()
        } else {
            "--cached".into()
        });
        args.push("--".into());
        args.push(path.as_os_str().to_owned());
        let bytes = client.run(&self.root, &args, false)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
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
