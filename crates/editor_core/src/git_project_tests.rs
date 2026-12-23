use super::*;

#[test]
fn unavailable_or_invalid_counts_are_not_a_successful_empty_update() {
    assert_eq!(tracking_counts(Ok("0\t0".into())).unwrap(), (0, 0));
    assert_eq!(tracking_counts(Ok("4\t23\n".into())).unwrap(), (4, 23));
    assert_eq!(
        tracking_counts(Err("timeout".into())).unwrap_err(),
        "timeout"
    );
    for invalid in ["", "0", "0 x", "-1 2", "0 0 1"] {
        assert!(tracking_counts(Ok(invalid.into())).is_err());
    }
}

#[test]
fn a_completed_revision_copy_finishes_bookkeeping_after_cancellation() {
    let f = Fixture::new();
    let id = "a".repeat(40);
    f.client.cancel();
    finish_revision_copy(&f.client, &f.root, &id, |completed| {
        completed.check_cancelled()?;
        assert_eq!(completed.options.trusted, f.client.options.trusted);
        Ok(f.root.clone())
    })
    .unwrap();
    let marker = f.root.join("heron-revision-copy");
    assert_eq!(fs::read_to_string(&marker).unwrap(), id);
    assert!(f.client.check_cancelled().is_err());
    let error = finish_revision_copy(&f.client, &f.root, &id, |_| Ok(marker)).unwrap_err();
    assert!(error.contains(f.root.to_str().unwrap()));
    let error =
        finish_revision_copy(&f.client, &f.root, &id, |_| Err("lookup failed".into())).unwrap_err();
    assert!(error.contains(f.root.to_str().unwrap()) && error.contains("lookup failed"));
}

#[test]
fn revision_object_preserves_literal_backslashes_where_valid() {
    let id = "b".repeat(40);
    let joined = revision_object(&id, &Path::new("folder").join("room.map")).unwrap();
    assert_eq!(joined, format!("{id}:folder/room.map"));
    let other = revision_object(&id, Path::new(r"folder\room.map")).unwrap();
    #[cfg(unix)]
    assert_eq!(other, format!(r"{id}:folder\room.map"));
    #[cfg(windows)]
    assert_eq!(other, joined);
}

#[test]
fn copied_files_never_pull_their_source_into_a_partial_commit() {
    let changes = parse_status(b"C  new.map\0source.map\0 M source.map\0").unwrap();
    let paths = [PathBuf::from("new.map")];
    let (selected, stage) = reviewed_paths(Path::new("."), &changes, &paths).unwrap();
    assert_eq!(selected, BTreeSet::from([Path::new("new.map")]));
    assert!(stage.is_empty());
}

#[test]
fn diff_preview_does_not_split_a_utf8_character() {
    let text = format!("{}čaj", "a".repeat(1023));
    let preview = preview_text(text.as_bytes(), 1024);
    assert!(!preview.contains('\u{fffd}'));
    assert!(preview.ends_with("committed.\n"));
}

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
            client: Client::new(Options {
                trusted: true,
                ..Default::default()
            }),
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
    let client = Client::new(Options {
        trusted: true,
        ..Default::default()
    });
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

#[cfg(unix)]
#[test]
fn git_commit_succeeds_when_a_hook_leaves_a_process_on_the_output_pipe() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let p = f.repo("project");
    f.git(&p.root, &["config", "core.hooksPath", ".git/hooks"]);
    let hook = p.root.join(".git/hooks/post-commit");
    fs::write(&hook, "#!/bin/sh\nsleep 8 &\n").unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    f.file(&p, "map.map", "first");
    let id = f.commit(&p, &[".gitignore", "map.map"], "First");
    assert_eq!(f.git(&p.root, &["rev-parse", "HEAD"]), id);
}

#[test]
fn git_data_commands_read_more_than_a_preview_and_name_what_was_too_large() {
    let f = Fixture::new();
    let p = f.repo("project");
    let map = "x".repeat(OUTPUT_LIMIT + 1);
    f.file(&p, "map.map", &map);
    let id = f.commit(&p, &["map.map"], "Large");
    let read = p.file_at(&f.client, &id, Path::new("map.map")).unwrap();
    assert!(read == map);
    let small = Client::new(Options {
        trusted: true,
        data_limit: 1024 * 1024,
        ..Default::default()
    });
    assert_eq!(
        p.file_at(&small, &id, Path::new("map.map")).unwrap_err(),
        "git show returned more than 1 MiB"
    );
}

#[cfg(unix)]
#[test]
fn git_initialization_that_cannot_write_the_ignore_rules_can_be_repeated() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let path = f.root.join("project");
    fs::create_dir(&path).unwrap();
    let ignore = path.join(".gitignore");
    fs::write(&ignore, "*.tmp").unwrap();
    fs::set_permissions(&ignore, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(f.client.initialize(&path, "").is_err());
    assert!(!path.join(".git").exists());
    assert_eq!(fs::read_to_string(&ignore).unwrap(), "*.tmp");
    fs::set_permissions(&ignore, fs::Permissions::from_mode(0o644)).unwrap();
    f.client.initialize(&path, "").unwrap();
    let text = fs::read_to_string(&ignore).unwrap();
    assert!(text.starts_with("*.tmp\n"));
    assert!(text.lines().any(|line| line == "**/autosave/"));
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

#[test]
fn git_update_preserves_ignored_local_asset() {
    let f = Fixture::new();
    let (a, b, _) = f.pair();
    f.file(&a, ".gitignore", "private.png\n");
    f.commit(&a, &[".gitignore"], "Ignore asset");
    a.push(&f.client).unwrap();
    b.update(&f.client).unwrap();
    f.file(&b, "private.png", "LOCAL ONLY CONTENT");
    assert!(b.snapshot(&f.client, None).unwrap().changes.is_empty());
    f.file(&a, "private.png", "REMOTE CONTENT");
    f.git(&a.root, &["add", "-f", "private.png"]);
    f.commit(&a, &["private.png"], "Track asset");
    a.push(&f.client).unwrap();
    let head = b.snapshot(&f.client, None).unwrap().head;
    assert!(b.update(&f.client).is_err());
    assert_eq!(b.snapshot(&f.client, None).unwrap().head, head);
    assert_eq!(
        fs::read_to_string(b.root.join("private.png")).unwrap(),
        "LOCAL ONLY CONTENT"
    );
}

#[test]
fn git_rename_rejects_unselected_recreated_source() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "old.map", "initial");
    f.commit(&p, &["old.map"], "Initial");
    f.git(&p.root, &["mv", "old.map", "new.map"]);
    f.file(&p, "old.map", "UNREVIEWED PRIVATE NOTES");
    let before = p.snapshot(&f.client, None).unwrap();
    eprintln!("before: {:?}", before.changes);
    let head = before.head;
    let index = f.git(&p.root, &["ls-files", "--stage"]);
    assert!(p
        .commit(&f.client, &[PathBuf::from("new.map")], "Rename only")
        .is_err());
    assert_eq!(p.snapshot(&f.client, None).unwrap().head, head);
    assert_eq!(f.git(&p.root, &["ls-files", "--stage"]), index);
    assert_eq!(
        fs::read_to_string(p.root.join("old.map")).unwrap(),
        "UNREVIEWED PRIVATE NOTES"
    );
}

#[test]
fn git_first_commit_preview_matches_worktree() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "first.map", "STAGED VERSION\n");
    f.git(&p.root, &["add", "first.map"]);
    f.file(&p, "first.map", "LATEST VERSION\n");
    let preview = p.diff(&f.client, Path::new("first.map")).unwrap();
    assert!(!preview.contains("STAGED VERSION"));
    assert!(preview.contains("LATEST VERSION"));
    let id = f.commit(&p, &["first.map"], "First");
    assert_eq!(
        p.file_at(&f.client, &id, Path::new("first.map")).unwrap(),
        "LATEST VERSION\n"
    );
}

#[cfg(unix)]
#[test]
fn git_status_disables_fsmonitor() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let p = f.repo("project");
    let hook = p.root.join("monitor.sh");
    fs::write(&hook, "#!/bin/sh\nprintf proof > monitor-ran\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    f.git(&p.root, &["config", "core.fsmonitor", "./monitor.sh"]);
    p.snapshot(&f.client, None).unwrap();
    assert!(!p.root.join("monitor-ran").exists());
}

#[test]
fn git_untrusted_project_cannot_execute_filters_or_write() {
    let f = Fixture::new();
    let p = f.repo("project");
    let untrusted = Client::default();
    assert_eq!(untrusted.discover(&p.root).unwrap().root, p.root);
    assert!(p.snapshot(&untrusted, None).is_err());
    assert!(p
        .configure_identity(&untrusted, "Other", "other@example.invalid")
        .is_err());
    assert_eq!(p.snapshot(&f.client, None).unwrap().user_name, "Map Author");
}
#[test]
fn git_preview_limit_and_disk_reserve_are_enforced() {
    assert!(preview_text(&vec![b'a'; 8192], 1024).contains("truncated"));
    assert!(preview_text("short".as_bytes(), 1024) == "short");
    assert!(check_space(100, 60, 41).is_err());
    assert!(check_space(100, 60, 40).is_ok());
    assert!(check_space(u64::MAX - 1, u64::MAX, 1).is_err());
}
#[test]
fn git_copy_cleanup_preserves_ignored_files_and_local_commits() {
    let f = Fixture::new();
    let p = f.repo("project");
    f.file(&p, "map.map", "original");
    f.file(&p, ".gitignore", "ignored.txt\n");
    let id = f.commit(&p, &["map.map", ".gitignore"], "Initial");
    let file = p
        .revision_copy(&f.client, &id, Path::new("map.map"), &f.root)
        .unwrap();
    let copy = f.client.discover(&file).unwrap();
    f.file(&copy, "ignored.txt", "private");
    assert!(p.remove_revision_copy(&f.client, &copy.root).is_err());
    assert!(file.exists());
    fs::remove_file(copy.root.join("ignored.txt")).unwrap();
    f.file(&copy, "map.map", "local commit");
    f.commit(&copy, &["map.map"], "Local");
    assert!(p.remove_revision_copy(&f.client, &copy.root).is_err());
    let clean = p
        .revision_copy(&f.client, &id, Path::new("map.map"), &f.root)
        .unwrap();
    p.remove_revision_copy(&f.client, clean.parent().unwrap())
        .unwrap();
    assert!(!clean.exists());
    assert!(file.exists());
}
#[test]
fn git_cancellation_remains_shared_by_client_clones() {
    let f = Fixture::new();
    let p = f.repo("project");
    let client = f.client.clone();
    client.cancel();
    assert!(p.snapshot(&f.client, None).is_err());
}
#[test]
fn git_history_limit_is_applied() {
    let f = Fixture::new();
    let p = f.repo("project");
    for i in 0..3 {
        f.file(&p, "map.map", &i.to_string());
        f.commit(&p, &["map.map"], "Change");
    }
    let mut limited = f.client.clone();
    limited.options.history_limit = 2;
    assert_eq!(p.history(&limited, None).unwrap().len(), 2);
}

#[test]
fn git_update_preserves_ignored_directory_collision() {
    let f = Fixture::new();
    let (a, b, _) = f.pair();
    f.file(&a, ".gitignore", "local/\n");
    f.commit(&a, &[".gitignore"], "Ignore folder");
    a.push(&f.client).unwrap();
    b.update(&f.client).unwrap();
    f.file(&b, "local/asset.txt", "keep local");
    f.file(&a, "local/asset.txt", "incoming");
    f.git(&a.root, &["add", "-f", "local/asset.txt"]);
    f.commit(&a, &["local/asset.txt"], "Add asset");
    a.push(&f.client).unwrap();
    assert!(b.update(&f.client).is_err());
    assert_eq!(
        fs::read_to_string(b.root.join("local/asset.txt")).unwrap(),
        "keep local"
    );
}
#[test]
fn git_merge_driver_setup_preserves_existing_attributes_and_quotes_executable() {
    let f = Fixture::new();
    let p = f.repo("project");
    let info = p.root.join(".git/info/attributes");
    fs::write(&info, "*.png binary\n").unwrap();
    let executable = f.root.join("Heron's editor");
    p.configure_map_merge(&f.client, &executable).unwrap();
    p.configure_map_merge(&f.client, &executable).unwrap();
    let text = fs::read_to_string(info).unwrap();
    assert!(text.starts_with("*.png binary"));
    assert_eq!(text.matches("*.map merge=heron-map").count(), 1);
    let driver = f.git(&p.root, &["config", "merge.heron-map.driver"]);
    assert!(driver.contains("--merge-map"));
    assert!(driver.contains("%O"));
    assert!(driver.contains("'\\''"));
}
#[test]
fn git_snapshot_reports_actual_push_destination_and_signing() {
    let f = Fixture::new();
    let (p, _, _) = f.pair();
    let remote = f.root.join("publish.git");
    fs::create_dir(&remote).unwrap();
    f.git(&remote, &["init", "--bare", "--quiet"]);
    p.configure_push_url(&f.client, remote.to_str().unwrap())
        .unwrap();
    p.configure_signing(&f.client, true).unwrap();
    let state = p.snapshot(&f.client, None).unwrap();
    assert!(state.signing);
    assert_eq!(state.push_urls, vec![remote.to_str().unwrap().to_owned()]);
    assert_ne!(state.remote_url.as_ref(), state.push_urls.first());
}

#[test]
#[ignore = "manual latency measurement"]
fn git_project_refresh_latency() {
    let f = Fixture::new();
    let (p, _, _) = f.pair();
    let start = Instant::now();
    p.snapshot(&f.client, None).unwrap();
    eprintln!("Git snapshot: {:?}", start.elapsed());
    f.file(&p, "map.map", "edited\n");
    let start = Instant::now();
    p.diff(&f.client, Path::new("map.map")).unwrap();
    eprintln!("Git preview (no redundant refresh): {:?}", start.elapsed());
}

const BRANCH_MAP: &str = "{\n\"classname\" \"worldspawn\"\n\"message\" \"first\"\n}\n";
const BRANCH_MAP_CHANGED: &str = "{\n\"classname\" \"worldspawn\"\n\"message\" \"second\"\n}\n";

impl Fixture {
    fn branch(&self, project: &Project, reference: &str) -> Branch {
        project
            .branches(&self.client)
            .unwrap()
            .into_iter()
            .find(|b| b.reference == reference)
            .unwrap()
    }
    fn branch_project(&self) -> Project {
        let project = self.repo("branches");
        self.file(&project, "room.map", BRANCH_MAP);
        self.commit(&project, &[".gitignore", "room.map"], "Initial map");
        self.git(&project.root, &["switch", "-c", "feature"]);
        self.file(&project, "room.map", BRANCH_MAP_CHANGED);
        self.file(&project, "textures/wall.txt", "asset in feature");
        self.commit(
            &project,
            &["room.map", "textures/wall.txt"],
            "Edit map and asset",
        );
        self.git(&project.root, &["switch", "main"]);
        project
    }
}

#[test]
fn git_branch_switch_loads_map_and_assets_without_detaching() {
    let f = Fixture::new();
    let p = f.branch_project();
    let target = f.branch(&p, "refs/heads/feature");
    // A tag with the same name must not redirect a local branch switch.
    f.git(&p.root, &["tag", "feature", "main"]);
    p.switch_branch(&f.client, &target, None, Some(Path::new("room.map")))
        .unwrap();
    let state = p.snapshot(&f.client, None).unwrap();
    assert_eq!(state.branch.as_deref(), Some("feature"));
    assert_eq!(state.head.as_deref(), Some(target.id.as_str()));
    assert_eq!(
        fs::read_to_string(p.root.join("room.map")).unwrap(),
        BRANCH_MAP_CHANGED
    );
    assert_eq!(
        fs::read_to_string(p.root.join("textures/wall.txt")).unwrap(),
        "asset in feature"
    );
    assert!(state.changes.is_empty());
}

#[test]
fn git_branch_create_uses_selected_tip_and_does_not_inherit_upstream() {
    let f = Fixture::new();
    let p = f.branch_project();
    f.git(&p.root, &["config", "branch.autoSetupMerge", "always"]);
    let target = f.branch(&p, "refs/heads/feature");
    p.switch_branch(
        &f.client,
        &target,
        Some("levels/místnost"),
        Some(Path::new("room.map")),
    )
    .unwrap();
    let state = p.snapshot(&f.client, None).unwrap();
    assert_eq!(state.branch.as_deref(), Some("levels/místnost"));
    assert_eq!(state.head.as_deref(), Some(target.id.as_str()));
    assert!(state.upstream.is_none());
    assert_eq!(f.branch(&p, "refs/heads/feature"), target);
}

#[test]
fn git_branch_remote_creates_tracking_branch_without_using_remote_head_alias() {
    let f = Fixture::new();
    let (a, b, _) = f.pair();
    f.file(&a, "map.map", BRANCH_MAP);
    f.commit(&a, &["map.map"], "Valid map");
    f.git(&a.root, &["switch", "-c", "levels/test"]);
    a.push(&f.client).unwrap();
    b.fetch(&f.client).unwrap();
    let branches = b.snapshot(&f.client, None).unwrap().branches;
    assert!(!branches
        .iter()
        .any(|branch| branch.reference == "refs/remotes/origin/HEAD"));
    let target = f.branch(&b, "refs/remotes/origin/levels/test");
    assert!(b.switch_branch(&f.client, &target, None, None).is_err());
    b.switch_branch(
        &f.client,
        &target,
        Some("local-test"),
        Some(Path::new("map.map")),
    )
    .unwrap();
    let state = b.snapshot(&f.client, None).unwrap();
    assert_eq!(state.branch.as_deref(), Some("local-test"));
    assert_eq!(state.upstream.as_deref(), Some("origin/levels/test"));
    assert_eq!(state.head.as_deref(), Some(target.id.as_str()));
    assert_eq!(state.ahead + state.behind, 0);
}

#[test]
fn git_branch_switch_preserves_untracked_staged_and_unstaged_changes() {
    for mode in ["untracked", "staged", "unstaged"] {
        let f = Fixture::new();
        let p = f.branch_project();
        let target = f.branch(&p, "refs/heads/feature");
        let path = if mode == "untracked" {
            "notes.txt"
        } else {
            "room.map"
        };
        f.file(&p, path, "LOCAL CONTENT");
        if mode == "staged" {
            f.git(&p.root, &["add", path]);
        }
        let before = p.snapshot(&f.client, None).unwrap();
        let index = f.git(&p.root, &["ls-files", "--stage"]);
        assert!(p
            .switch_branch(&f.client, &target, Some("new"), None)
            .is_err());
        let after = p.snapshot(&f.client, None).unwrap();
        assert_eq!(before.head, after.head);
        assert_eq!(before.branch, after.branch);
        assert_eq!(before.changes, after.changes);
        assert_eq!(index, f.git(&p.root, &["ls-files", "--stage"]));
        assert_eq!(
            fs::read_to_string(p.root.join(path)).unwrap(),
            "LOCAL CONTENT"
        );
        assert!(!after.branches.iter().any(|b| b.name() == "new"));
    }
}

#[test]
fn git_branch_switch_preserves_ignored_files_and_does_not_create_failed_branch() {
    for path in ["private.txt", "private/asset.txt"] {
        let f = Fixture::new();
        let p = f.branch_project();
        f.file(&p, ".gitignore", "private.txt\nprivate/\n");
        f.commit(&p, &[".gitignore"], "Ignore private files");
        f.git(&p.root, &["switch", "feature"]);
        f.file(&p, path, "TRACKED CONTENT");
        f.commit(&p, &[path], "Track incoming asset");
        f.git(&p.root, &["switch", "main"]);
        f.file(&p, path, "PRIVATE LOCAL CONTENT");
        let target = f.branch(&p, "refs/heads/feature");
        assert!(p
            .switch_branch(&f.client, &target, Some("new"), None)
            .is_err());
        let state = p.snapshot(&f.client, None).unwrap();
        assert_eq!(state.branch.as_deref(), Some("main"));
        assert!(!state.branches.iter().any(|b| b.name() == "new"));
        assert_eq!(
            fs::read_to_string(p.root.join(path)).unwrap(),
            "PRIVATE LOCAL CONTENT"
        );
    }
}

#[test]
fn git_branch_switch_rejects_invalid_or_missing_open_map_before_checkout() {
    for invalid in [false, true] {
        let f = Fixture::new();
        let p = f.branch_project();
        f.git(&p.root, &["switch", "feature"]);
        if invalid {
            f.file(&p, "room.map", "{");
        } else {
            fs::remove_file(p.root.join("room.map")).unwrap();
        }
        f.commit(&p, &["room.map"], "Break map");
        f.git(&p.root, &["switch", "main"]);
        let target = f.branch(&p, "refs/heads/feature");
        assert!(p
            .switch_branch(&f.client, &target, Some("new"), Some(Path::new("room.map")))
            .is_err());
        let state = p.snapshot(&f.client, None).unwrap();
        assert_eq!(state.branch.as_deref(), Some("main"));
        assert!(!state.branches.iter().any(|b| b.name() == "new"));
        assert_eq!(
            fs::read_to_string(p.root.join("room.map")).unwrap(),
            BRANCH_MAP
        );
    }
}

#[test]
fn git_branch_create_rejects_invalid_or_existing_names_without_resetting() {
    let f = Fixture::new();
    let p = f.branch_project();
    let target = f.branch(&p, "refs/heads/feature");
    let before = p.snapshot(&f.client, None).unwrap();
    for name in [
        "", "main", "feature", "HEAD", "-force", "@{-1}", "a..b", "a b", "x\ny", "x\0y",
        "../other", "a.lock",
    ] {
        assert!(
            p.switch_branch(&f.client, &target, Some(name), None)
                .is_err(),
            "{name:?}"
        );
        let after = p.snapshot(&f.client, None).unwrap();
        assert_eq!(after.branch, before.branch);
        assert_eq!(after.branches, before.branches);
    }
}

#[test]
fn git_branch_switch_rejects_stale_tips_and_non_branch_references() {
    let f = Fixture::new();
    let p = f.branch_project();
    let target = f.branch(&p, "refs/heads/feature");
    f.git(&p.root, &["branch", "-f", "feature", "main"]);
    assert!(p.switch_branch(&f.client, &target, None, None).is_err());
    f.git(&p.root, &["tag", "preview"]);
    let tag = Branch {
        reference: "refs/tags/preview".into(),
        id: f.branch(&p, "refs/heads/main").id,
    };
    assert!(p.switch_branch(&f.client, &tag, Some("new"), None).is_err());
    f.git(&p.root, &["branch", "-d", "feature"]);
    assert!(p.switch_branch(&f.client, &target, None, None).is_err());
    assert_eq!(
        p.snapshot(&f.client, None).unwrap().branch.as_deref(),
        Some("main")
    );
}

#[test]
fn git_branch_switch_respects_other_worktrees_and_merge_state() {
    let f = Fixture::new();
    let p = f.branch_project();
    let target = f.branch(&p, "refs/heads/feature");
    let worktree = f.root.join("other");
    f.git(
        &p.root,
        &["worktree", "add", worktree.to_str().unwrap(), "feature"],
    );
    assert!(p.switch_branch(&f.client, &target, None, None).is_err());
    f.git(&p.root, &["worktree", "remove", worktree.to_str().unwrap()]);
    fs::write(p.root.join(".git/MERGE_HEAD"), &target.id).unwrap();
    assert!(p.switch_branch(&f.client, &target, None, None).is_err());
    assert_eq!(
        p.snapshot(&f.client, None).unwrap().branch.as_deref(),
        Some("main")
    );
}

#[test]
fn git_branch_cancel_and_untrusted_client_never_switch_or_create() {
    let f = Fixture::new();
    let p = f.branch_project();
    let target = f.branch(&p, "refs/heads/feature");
    let untrusted = Client::default();
    assert!(p
        .switch_branch(&untrusted, &target, Some("new"), None)
        .is_err());
    let cancelled = Client::new(f.client.options.clone());
    cancelled.cancel();
    assert!(p
        .switch_branch(&cancelled, &target, Some("new"), None)
        .is_err());
    let state = p.snapshot(&f.client, None).unwrap();
    assert_eq!(state.branch.as_deref(), Some("main"));
    assert!(!state.branches.iter().any(|b| b.name() == "new"));
}
