use super::*;

struct Fixture {
    root: PathBuf,
    client: Client,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "heron-git-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self {
            root,
            client: Client::default(),
        }
    }
    fn repo(&self, name: &str) -> Project {
        let path = self.root.join(name);
        fs::create_dir(&path).unwrap();
        let project = self.client.initialize(&path, "").unwrap();
        self.identity(&project);
        project
    }
    fn identity(&self, project: &Project) {
        project
            .configure_identity(&self.client, "Map Author", "author@example.invalid")
            .unwrap();
        self.git(&project.root, &["config", "commit.gpgSign", "false"]);
        self.git(&project.root, &["config", "core.hooksPath", "/dev/null"]);
    }
    fn git(&self, path: &Path, args: &[&str]) -> String {
        self.client.text(path, args).unwrap()
    }
    fn file(&self, project: &Project, path: &str, text: &str) {
        if let Some(parent) = project.root.join(path).parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(project.root.join(path), text).unwrap();
    }
    fn commit(&self, project: &Project, paths: &[&str], message: &str) -> String {
        project
            .commit(
                &self.client,
                &paths.iter().map(PathBuf::from).collect::<Vec<_>>(),
                message,
            )
            .unwrap()
    }
    fn pair(&self) -> (Project, Project, PathBuf) {
        let remote = self.root.join("server.git");
        fs::create_dir(&remote).unwrap();
        self.git(
            &remote,
            &["init", "--bare", "--quiet", "--initial-branch=main"],
        );
        let a = self.repo("alice");
        self.git(
            &a.root,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        self.file(&a, "map.map", "first map\n");
        self.commit(&a, &[".gitignore", "map.map"], "First map");
        a.push(&self.client).unwrap();
        let b = self
            .client
            .clone_project(remote.to_str().unwrap(), &self.root.join("bob"))
            .unwrap();
        self.identity(&b);
        (a, b, remote)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn git_project_status_handles_unicode_spaces_renames_and_literal_pathspecs() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "místnost [1].map", "map one");
    f.file(&p, "other.map", "untouched");
    f.commit(&p, &["místnost [1].map", "other.map"], "Add maps");
    f.git(&p.root, &["mv", "místnost [1].map", "renamed map.map"]);
    f.file(&p, "-notes.map", "new");
    let state = p.snapshot(&f.client, None).unwrap();
    let rename = state
        .changes
        .iter()
        .find(|c| c.path == Path::new("renamed map.map"))
        .unwrap();
    assert_eq!(
        rename.previous_path.as_deref(),
        Some(Path::new("místnost [1].map"))
    );
    assert!(state
        .changes
        .iter()
        .any(|c| c.path == Path::new("-notes.map")));
    assert_eq!(state.user_name, "Map Author");
    assert_eq!(state.maps.len(), 3);
}
#[test]
fn git_project_commit_leaves_unreviewed_staged_files_out_of_the_commit() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "a.map", "a");
    f.file(&p, "b.map", "b");
    f.commit(&p, &["a.map", "b.map"], "First");
    f.file(&p, "a.map", "changed a");
    f.file(&p, "b.map", "changed b");
    f.git(&p.root, &["add", "--", "b.map"]);
    let id = f.commit(&p, &["a.map"], "Only the reviewed map");
    assert_eq!(
        p.file_at(&f.client, &id, Path::new("a.map")).unwrap(),
        "changed a"
    );
    assert_eq!(p.file_at(&f.client, &id, Path::new("b.map")).unwrap(), "b");
    let state = p.snapshot(&f.client, None).unwrap();
    let b = state
        .changes
        .iter()
        .find(|c| c.path == Path::new("b.map"))
        .unwrap();
    assert_eq!(b.status, "M ");
}
#[test]
fn git_project_push_and_fast_forward_update_transfer_maps_and_assets() {
    let f = Fixture::new();
    let (a, b, _) = f.pair();
    f.file(&a, "map.map", "new map\n");
    f.file(&a, ".heron-brush/models/židle.glb", "model bytes");
    let id = f.commit(
        &a,
        &["map.map", ".heron-brush/models/židle.glb"],
        "Add a chair",
    );
    a.push(&f.client).unwrap();
    assert!(b.update(&f.client).unwrap());
    assert_eq!(
        fs::read_to_string(b.root.join("map.map")).unwrap(),
        "new map\n"
    );
    assert_eq!(
        fs::read(b.root.join(".heron-brush/models/židle.glb")).unwrap(),
        b"model bytes"
    );
    assert_eq!(b.snapshot(&f.client, None).unwrap().head, Some(id));
    assert!(!b.update(&f.client).unwrap());
}
#[test]
fn git_project_dirty_update_keeps_local_changes_and_untracked_files() {
    let f = Fixture::new();
    let (a, b, _) = f.pair();
    f.file(&a, "map.map", "remote");
    f.commit(&a, &["map.map"], "Remote");
    a.push(&f.client).unwrap();
    f.file(&b, "map.map", "local unsaved work");
    f.file(&b, "notes.txt", "notes");
    let old = b.snapshot(&f.client, None).unwrap().head;
    assert!(b.update(&f.client).is_err());
    assert_eq!(
        fs::read_to_string(b.root.join("map.map")).unwrap(),
        "local unsaved work"
    );
    assert_eq!(
        fs::read_to_string(b.root.join("notes.txt")).unwrap(),
        "notes"
    );
    assert_eq!(b.snapshot(&f.client, None).unwrap().head, old);
}
#[test]
fn git_project_divergence_never_merges_or_discards_either_history() {
    let f = Fixture::new();
    let (a, b, _) = f.pair();
    f.file(&a, "map.map", "remote");
    f.commit(&a, &["map.map"], "Remote");
    a.push(&f.client).unwrap();
    f.file(&b, "map.map", "local");
    let local = f.commit(&b, &["map.map"], "Local");
    assert!(b.update(&f.client).unwrap_err().contains("diverged"));
    assert_eq!(b.snapshot(&f.client, None).unwrap().head, Some(local));
    assert_eq!(fs::read_to_string(b.root.join("map.map")).unwrap(), "local");
    assert!(b.push(&f.client).is_err());
    let state = b.snapshot(&f.client, None).unwrap();
    assert_eq!((state.ahead, state.behind), (1, 1));
}
#[test]
fn git_project_revision_copy_contains_historical_assets_without_switching_current_branch() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "map.map", "old map");
    f.file(&p, "textures/wall.png", "old pixels");
    let old = f.commit(&p, &["map.map", "textures/wall.png"], "Old version");
    f.file(&p, "map.map", "new map");
    f.file(&p, "textures/wall.png", "new pixels");
    let head = f.commit(&p, &["map.map", "textures/wall.png"], "New version");
    let path = p
        .revision_copy(&f.client, &old, Path::new("map.map"), &f.root)
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "old map");
    assert_eq!(
        fs::read_to_string(path.parent().unwrap().join("textures/wall.png")).unwrap(),
        "old pixels"
    );
    assert_eq!(p.snapshot(&f.client, None).unwrap().head, Some(head));
    assert_eq!(
        fs::read_to_string(p.root.join("map.map")).unwrap(),
        "new map"
    );
}
#[test]
fn git_project_initialization_excludes_generated_files_but_keeps_model_assets() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "target/cache", "ignored");
    f.file(&p, "autosave/a.map", "backup");
    f.file(&p, ".heron-brush/models/a.glb", "asset");
    let state = p.snapshot(&f.client, None).unwrap();
    assert!(state
        .changes
        .iter()
        .any(|c| c.path == Path::new(".heron-brush/models/a.glb")));
    assert!(!state
        .changes
        .iter()
        .any(|c| c.path.starts_with("target") || c.path.starts_with("autosave")));
}
#[test]
fn git_project_rejects_parent_paths_option_urls_and_external_helpers() {
    for url in [
        "-x",
        "ext::anything",
        "ssh-command::anything",
        "https://secret@example.invalid/maps.git",
        "https://u:secret@example.invalid/maps.git",
    ] {
        assert!(validate_remote(url).is_err(), "{url}");
    }
    for url in [
        "https://gitlab.com/team/maps.git",
        "git@codeberg.org:team/maps.git",
        "ssh://git@example.invalid:2222/maps.git",
    ] {
        assert!(validate_remote(url).is_ok(), "{url}");
    }
    for path in ["../map.map", ".git/config", "/tmp/map.map"] {
        assert!(relative(Path::new(path)).is_err());
    }
    assert_eq!(
        safe_url("https://u:secret@example.invalid/maps.git"),
        "https://example.invalid/maps.git"
    );
}
#[test]
fn git_project_existing_destination_is_never_overwritten() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "important.map", "keep me");
    assert!(f
        .client
        .clone_project("https://example.invalid/maps.git", &p.root)
        .is_err());
    assert_eq!(
        fs::read_to_string(p.root.join("important.map")).unwrap(),
        "keep me"
    );
}

#[test]
fn git_project_commits_staged_renames_and_deletions_without_other_changes() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "old.map", "original");
    f.file(&p, "removed.map", "remove");
    f.file(&p, "keep.map", "keep");
    f.commit(
        &p,
        &[".gitignore", "old.map", "removed.map", "keep.map"],
        "First",
    );
    f.git(&p.root, &["mv", "old.map", "new.map"]);
    fs::remove_file(p.root.join("removed.map")).unwrap();
    f.file(&p, "keep.map", "unreviewed");
    f.commit(&p, &["new.map", "removed.map"], "Rename and remove maps");
    let state = p.snapshot(&f.client, None).unwrap();
    assert_eq!(state.changes.len(), 1);
    assert_eq!(state.changes[0].path, Path::new("keep.map"));
    assert_eq!(
        p.file_at(
            &f.client,
            state.head.as_deref().unwrap(),
            Path::new("new.map")
        )
        .unwrap(),
        "original"
    );
    assert!(p
        .file_at(
            &f.client,
            state.head.as_deref().unwrap(),
            Path::new("old.map")
        )
        .is_err());
}
#[test]
fn git_project_preview_includes_untracked_and_initial_staged_files() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "first.map", "new map\n");
    assert!(p
        .diff(&f.client, Path::new("first.map"))
        .unwrap()
        .contains("+new map"));
    f.git(&p.root, &["add", "--", "first.map"]);
    assert!(p
        .diff(&f.client, Path::new("first.map"))
        .unwrap()
        .contains("+new map"));
}
#[test]
fn git_project_connects_local_projects_to_a_remote_and_preserves_author_identity() {
    let f = Fixture::new();
    let p = f.repo("project");
    let remote = f.root.join("server.git");
    fs::create_dir(&remote).unwrap();
    f.git(
        &remote,
        &["init", "--bare", "--quiet", "--initial-branch=main"],
    );
    p.configure_remote(&f.client, remote.to_str().unwrap())
        .unwrap();
    f.file(&p, "map.map", "first");
    f.commit(&p, &[".gitignore", "map.map"], "First");
    p.push(&f.client).unwrap();
    assert!(p.snapshot(&f.client, None).unwrap().upstream.is_some());
    assert_eq!(
        f.git(&p.root, &["log", "-1", "--format=%an <%ae>"]),
        "Map Author <author@example.invalid>"
    );
}
#[test]
fn git_project_cancel_before_update_never_changes_working_files() {
    let f = Fixture::new();
    let (a, b, _) = f.pair();
    f.file(&a, "map.map", "incoming");
    f.commit(&a, &["map.map"], "Update");
    a.push(&f.client).unwrap();
    let client = Client::default();
    client.cancel();
    assert!(b.update(&client).is_err());
    assert_eq!(
        fs::read_to_string(b.root.join("map.map")).unwrap(),
        "first map\n"
    );
}

#[test]
fn git_project_commits_previously_staged_deletions() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "removed.map", "original");
    f.commit(&p, &[".gitignore", "removed.map"], "First");
    f.git(&p.root, &["rm", "--", "removed.map"]);
    f.commit(&p, &["removed.map"], "Remove map");
    assert!(p.snapshot(&f.client, None).unwrap().changes.is_empty());
}
#[cfg(unix)]
#[test]
fn git_project_publish_honors_user_hooks_and_keeps_local_commit() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let p = f.repo("project");
    let remote = f.root.join("server.git");
    fs::create_dir(&remote).unwrap();
    f.git(
        &remote,
        &["init", "--bare", "--quiet", "--initial-branch=main"],
    );
    p.configure_remote(&f.client, remote.to_str().unwrap())
        .unwrap();
    f.file(&p, "map.map", "first");
    let id = f.commit(&p, &[".gitignore", "map.map"], "First");
    f.git(&p.root, &["config", "core.hooksPath", ".git/hooks"]);
    let hook = p.root.join(".git/hooks/pre-push");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(p.push(&f.client).is_err());
    assert_eq!(
        p.snapshot(&f.client, None).unwrap().head.as_deref(),
        Some(id.as_str())
    );
    assert!(f
        .git(&remote, &["for-each-ref", "--format=%(refname)"])
        .is_empty());
}

#[test]
fn git_project_update_never_deletes_the_open_map_or_loads_invalid_source() {
    for invalid in [false, true] {
        let f = Fixture::new();
        let (a, b, _) = f.pair();
        if invalid {
            f.file(&a, "map.map", "{");
        } else {
            fs::remove_file(a.root.join("map.map")).unwrap();
        }
        f.commit(&a, &["map.map"], "Change map");
        a.push(&f.client).unwrap();
        let head = b.snapshot(&f.client, None).unwrap().head;
        assert!(b.update_map(&f.client, Some(Path::new("map.map"))).is_err());
        assert_eq!(
            fs::read_to_string(b.root.join("map.map")).unwrap(),
            "first map\n"
        );
        let state = b.snapshot(&f.client, None).unwrap();
        assert_eq!(state.head, head);
        assert_eq!(state.behind, 1);
    }
}
#[test]
fn git_project_generated_files_are_ignored_beside_nested_maps() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "levels/autosave/room.1.map", "generated");
    f.file(&p, "levels/.heron-brush/cache/temp", "generated");
    f.file(&p, "levels/.heron-brush/models/part.glb", "model");
    let state = p.snapshot(&f.client, None).unwrap();
    assert!(state
        .changes
        .iter()
        .all(|c| !c.path.to_string_lossy().contains("autosave")
            && !c.path.to_string_lossy().contains("cache")));
    assert!(state
        .changes
        .iter()
        .any(|c| c.path == Path::new("levels/.heron-brush/models/part.glb")));
}

#[test]
fn git_project_rejected_push_preserves_both_commits_and_uncommitted_edits() {
    let f = Fixture::new();
    let (alice, bob, remote) = f.pair();
    f.file(&alice, "map.map", "Alice's published map");
    let published = f.commit(&alice, &["map.map"], "Alice edits the room");
    alice.push(&f.client).unwrap();

    f.file(&bob, "map.map", "Bob's committed map");
    let local = f.commit(&bob, &["map.map"], "Bob edits the room");
    f.file(&bob, "map.map", "Bob's staged edit");
    f.git(&bob.root, &["add", "map.map"]);
    f.file(&bob, "map.map", "Bob's latest edit");

    assert!(bob.push(&f.client).is_err());
    bob.fetch(&f.client).unwrap();
    let state = bob.snapshot(&f.client, None).unwrap();
    assert_eq!((state.ahead, state.behind), (1, 1));
    assert_eq!(state.head.as_ref(), Some(&local));
    assert_eq!(state.incoming_revision.as_ref(), Some(&published));
    assert_eq!(f.git(&remote, &["rev-parse", "refs/heads/main"]), published);
    assert_eq!(f.git(&bob.root, &["show", ":map.map"]), "Bob's staged edit");
    assert_eq!(
        fs::read_to_string(bob.root.join("map.map")).unwrap(),
        "Bob's latest edit"
    );
}

#[test]
fn git_project_push_publishes_only_the_active_branch_to_its_named_upstream() {
    let f = Fixture::new();
    let (alice, _, remote) = f.pair();
    let initial = f.git(&remote, &["rev-parse", "refs/heads/main"]);
    f.git(&alice.root, &["branch", "--track", "room", "origin/main"]);
    f.file(&alice, "map.map", "unfinished main branch edit");
    f.commit(&alice, &["map.map"], "Work on main");
    f.git(&alice.root, &["switch", "room"]);
    // 'room' tracks 'main' on the server. Unpublished commits on 'lighting' must stay local.
    f.git(&alice.root, &["branch", "lighting", "main"]);
    f.git(&remote, &["branch", "lighting", &initial]);
    f.git(&alice.root, &["config", "push.default", "matching"]);
    f.file(&alice, "map.map", "ready for review");
    let reviewed = f.commit(&alice, &["map.map"], "Finish the room");
    alice.push(&f.client).unwrap();

    assert_eq!(f.git(&remote, &["rev-parse", "refs/heads/main"]), reviewed);
    assert_eq!(
        f.git(&remote, &["rev-parse", "refs/heads/lighting"]),
        initial
    );
    assert!(f.git(&remote, &["branch", "--list", "room"]).is_empty());
    let state = alice.snapshot(&f.client, None).unwrap();
    assert_eq!(state.upstream.as_deref(), Some("origin/main"));
    assert_eq!((state.ahead, state.behind), (0, 0));
}

#[test]
fn git_project_compares_a_fetched_map_in_3d_before_updating_the_open_map() {
    use crate::document::Document;
    use geometry_math::bbox::Bbox3d;

    let f = Fixture::new();
    let (alice, bob, _) = f.pair();
    let map = Path::new("map.map");
    let mut open = Document::new(Default::default());
    let original = open.to_map_text();
    f.file(&alice, "map.map", &original);
    let base = f.commit(&alice, &["map.map"], "Start the room");
    alice.push(&f.client).unwrap();
    assert!(bob.update_map(&f.client, Some(map)).unwrap());

    let brush = map_model::shapes::create_cuboid(
        &open.world_bounds(),
        &Bbox3d::from_scalars(-8.0, 8.0),
        "stone",
    )
    .unwrap();
    let mut edited = Document::new(Default::default());
    edited.add_brushes(vec![brush]);
    let incoming = edited.to_map_text();
    f.file(&alice, "map.map", &incoming);
    let published = f.commit(&alice, &["map.map"], "Add a stone block");
    alice.push(&f.client).unwrap();

    bob.fetch(&f.client).unwrap();
    let before = bob.snapshot(&f.client, Some(map)).unwrap();
    assert_eq!(before.head, Some(base));
    assert_eq!((before.ahead, before.behind), (0, 1));
    let revision = before.incoming_revision.unwrap();
    assert_eq!(revision, published);
    let source = bob.file_at(&f.client, &revision, map).unwrap();
    open.compare_revision(&revision, &source).unwrap();
    let diff = open.revision_comparison().unwrap();
    // Compare incoming uses the fetched map as the baseline and the open map as current.
    assert_eq!((diff.added, diff.removed, diff.changed), (0, 1, 0));
    assert!(!diff.lines.is_empty());
    assert_eq!(open.to_map_text(), original);
    assert_eq!(fs::read_to_string(bob.root.join(map)).unwrap(), original);

    assert!(bob.update_map(&f.client, Some(map)).unwrap());
    assert_eq!(fs::read_to_string(bob.root.join(map)).unwrap(), incoming);
    let after = bob.snapshot(&f.client, Some(map)).unwrap();
    assert_eq!(after.head, Some(published));
    assert_eq!((after.ahead, after.behind), (0, 0));
    assert!(after.changes.is_empty());
}
