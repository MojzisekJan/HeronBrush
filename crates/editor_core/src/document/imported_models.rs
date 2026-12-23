//! File-backed static model entities, independent of game entity definitions.
use super::*;
const PROPERTY: &str = "_heron_model";
fn key(entity: &EntityNode) -> Option<String> {
    Some(format!(
        "#import/{}/{}/{}",
        entity.property(PROPERTY)?,
        entity.property("angles").unwrap_or("0 0 0"),
        entity.property("modelscale").unwrap_or("1")
    ))
}
impl Document {
    /// Inserts a validated model reference as one undoable point entity.
    pub fn import_model(&mut self, path: &Path, origin: Vec3d) -> Result<NodeId, String> {
        let layer = self.current_layer();
        if self.in_transaction() || !self.layer_is_editable(layer) {
            return Err("The current layer cannot be edited.".into());
        }
        if !origin.v.iter().all(|v| v.is_finite()) || !self.world_bounds.contains_point(origin) {
            return Err("Model placement must be inside the world bounds.".into());
        }
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        if !matches!(
            path.extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("obj" | "glb")
        ) {
            return Err("Choose an OBJ or GLB model".into());
        }
        if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 256 * 1024 * 1024 {
            return Err("Model exceeds 256 MiB".into());
        }
        let named = path.to_string_lossy().into_owned();
        let model = self
            .model_store
            .model(&named)
            .ok_or("The model could not be loaded; see the log for details")?;
        if model
            .triangles
            .iter()
            .flat_map(|t| t.positions)
            .any(|p| ![p.x(), p.y(), p.z()].iter().all(|v| v.is_finite()))
        {
            return Err("Model contains non-finite positions".into());
        }
        let reference = self
            .path
            .as_ref()
            .and_then(|map| map.parent())
            .and_then(|folder| path.strip_prefix(folder).ok())
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let mut entity = EntityNode {
            properties: vec![
                ("classname".into(), "heron_model".into()),
                (PROPERTY.into(), reference),
                ("angles".into(), "0 0 0".into()),
                (
                    "modelscale".into(),
                    if path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
                    {
                        "32"
                    } else {
                        "1"
                    }
                    .into(),
                ),
            ],
            children: vec![],
        };
        entity.set_origin(origin);
        let node = Node::new(NodeKind::Entity(entity));
        let id = node.id;
        if !self.apply_and_record(Edit::Added {
            layer,
            nodes: vec![node],
        }) {
            return Err("Model insertion exceeds the live session limit".into());
        }
        self.select_only(id);
        // apply_and_record already refreshes the model set for an insertion.
        Ok(id)
    }
    /// Copies a model and its referenced OBJ material/image files beside the saved map.
    /// Undo removes the entity, retaining the reusable asset files.
    pub fn import_model_copy(&mut self, source: &Path, origin: Vec3d) -> Result<NodeId, String> {
        let Some(folder) = self
            .path
            .as_ref()
            .and_then(|map| map.parent())
            .map(Path::to_owned)
        else {
            return self.import_model(source, origin);
        };
        let copied = copy_model_bundle(source, &folder)?;
        self.import_model(&copied, origin)
    }

    /// Copies the imported models a map saved at `path` needs, and returns the new
    /// reference for each old one, with a message for every model that was not copied.
    ///
    /// A model that cannot be copied never stops the map from being written. Its
    /// reference then names the file where it was last known to be.
    ///
    /// Backups go to one folder every few minutes, so for them `copies` leaves out the
    /// models whose files, there and here, are as the last backup left them.
    pub(super) fn imported_references_for(
        &self,
        path: &Path,
        copies: BundleCheck,
    ) -> std::io::Result<(std::collections::BTreeMap<String, String>, Vec<String>)> {
        let entities = node::point_entities_by_layer(&self.tree.world);
        if entities.is_empty() {
            return Ok(Default::default());
        }
        let folder = path.parent().unwrap_or(Path::new("."));
        let folder = if folder.is_absolute() {
            folder.to_owned()
        } else {
            std::env::current_dir()?.join(folder)
        };
        let same_folder = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|p| folder.canonicalize().is_ok_and(|f| f == p));
        let mut refs = std::collections::BTreeMap::new();
        let mut problems = Vec::new();
        let mut unresolved = std::collections::HashSet::new();
        let mut resolved: HashMap<std::path::PathBuf, Option<String>> = HashMap::new();
        for (_, entity, _) in entities {
            let Some(reference) = entity.property(PROPERTY) else {
                continue;
            };
            if refs.contains_key(reference)
                || unresolved.contains(reference)
                || (same_folder && !Path::new(reference).is_absolute())
            {
                continue;
            }
            let Some(named) = self.imported_model_path(entity) else {
                // A relative reference in a map that has no folder yet.
                unresolved.insert(reference);
                problems.push(crate::i18n::fill(
                    "Could not load {}: {}",
                    &[reference, "Imported model path is unresolved"],
                ));
                continue;
            };
            let source = named.canonicalize();
            let key = source.as_ref().unwrap_or(&named).clone();
            let copied = resolved.entry(key).or_insert_with(|| {
                let copy =
                    source
                        .map_err(|error| error.to_string())
                        .and_then(|source| match copies {
                            BundleCheck::Contents => copy_model_bundle(&source, &folder),
                            BundleCheck::Stamps => self.back_up_model_bundle(&source, &folder),
                        });
                match copy {
                    Ok(copied) => Some(
                        copied
                            .strip_prefix(&folder)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                    ),
                    Err(error) => {
                        problems.push(crate::i18n::fill(
                            "Could not load {}: {}",
                            &[&named.display().to_string(), &error],
                        ));
                        None
                    }
                }
            });
            let replacement = match copied {
                Some(copied) => copied.clone(),
                None => std::path::absolute(&named)
                    .unwrap_or(named)
                    .to_string_lossy()
                    .into_owned(),
            };
            refs.insert(reference.to_owned(), replacement);
        }
        Ok((refs, problems))
    }

    /// [`copy_model_bundle`], without reading a model again whose files are all as they
    /// were after the last time.
    fn back_up_model_bundle(
        &self,
        source: &Path,
        folder: &Path,
    ) -> Result<std::path::PathBuf, String> {
        let key = (source.to_owned(), folder.to_owned());
        let mut known = self.backed_up_models.borrow_mut();
        if let Some(copy) = known.get(&key) {
            if copy
                .files
                .iter()
                .all(|(path, stamp)| file_stamp(path).as_ref() == Some(stamp))
            {
                return Ok(copy.model.clone());
            }
        }
        known.remove(&key);
        let (model, sources) = copy_model_files(source, folder)?;
        let (Some(from), Some(to)) = (source.parent(), model.parent()) else {
            return Ok(model);
        };
        let files: Option<Vec<_>> = sources
            .into_iter()
            .flat_map(|(name, stamp)| {
                let copy = to.join(&name);
                let copied = file_stamp(&copy);
                [
                    stamp.map(|stamp| (from.join(name), stamp)),
                    copied.map(|stamp| (copy, stamp)),
                ]
            })
            .collect();
        if let Some(files) = files {
            let model = model.clone();
            known.insert(key, BackedUpModel { model, files });
        }
        Ok(model)
    }

    pub(super) fn adopt_imported_references(
        &mut self,
        refs: &std::collections::BTreeMap<String, String>,
        previous_path: Option<&Path>,
    ) {
        fn visit(
            node: &mut Node,
            refs: &std::collections::BTreeMap<String, String>,
            previous_folder: Option<&Path>,
        ) {
            let children = match &mut node.kind {
                NodeKind::Entity(entity) => {
                    if let Some(reference) = entity.property(PROPERTY) {
                        let replacement = refs.get(reference).cloned().or_else(|| {
                            previous_folder
                                .filter(|_| !Path::new(reference).is_absolute())
                                .map(|folder| folder.join(reference).to_string_lossy().into_owned())
                        });
                        if let Some(value) = replacement {
                            entity.set_property(PROPERTY, value);
                        }
                    }
                    &mut entity.children
                }
                NodeKind::Group(group) => &mut group.children,
                NodeKind::Layer(layer) => &mut layer.children,
                _ => return,
            };
            for child in children {
                visit(child, refs, previous_folder);
            }
        }
        // Deleted models may exist only in history. Keep their source directory even
        // when Save As did not need to copy any currently visible models.
        let previous_folder = previous_path
            .and_then(Path::parent)
            .and_then(|p| std::path::absolute(p).ok());
        let current_folder = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .and_then(|p| std::path::absolute(p).ok());
        let moved_from = previous_folder
            .as_deref()
            .filter(|p| Some(*p) != current_folder.as_deref());
        for layer in &mut self.tree.world.layers {
            for node in &mut layer.children {
                visit(node, refs, None);
            }
        }
        self.history
            .visit_nodes_mut(|node| visit(node, refs, moved_from));
        if let Some(nodes) = &mut self.transaction {
            for node in nodes {
                visit(node, refs, moved_from);
            }
        }
        if !refs.is_empty() {
            self.mark_changed();
        }
    }

    /// Rewrites the model references under `nodes` for the clipboard: a reference
    /// relative to this map becomes absolute, so it still names the same file when it
    /// is pasted into a map somewhere else, or into one not saved yet.
    pub(super) fn absolute_model_references(&self, nodes: &mut [Node]) {
        let Some(folder) = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .and_then(|p| std::path::absolute(p).ok())
        else {
            return;
        };
        rewrite_model_references(nodes, &|reference| {
            let path = Path::new(reference);
            (!crate::files::is_absolute(path))
                .then(|| folder.join(path).to_string_lossy().into_owned())
        });
    }

    /// The reverse for a paste: an absolute reference to a file in this map's folder
    /// goes back to being relative, as the map's own references are.
    pub(super) fn relative_model_references(&self, nodes: &mut [Node]) {
        let Some(folder) = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .and_then(|p| std::path::absolute(p).ok())
        else {
            return;
        };
        rewrite_model_references(nodes, &|reference| {
            Path::new(reference)
                .strip_prefix(&folder)
                .ok()
                .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        });
    }

    /// Resolves a model reference relative to its source map.
    pub fn imported_model_path(&self, entity: &EntityNode) -> Option<std::path::PathBuf> {
        let path = Path::new(entity.property(PROPERTY)?);
        Some(if crate::files::is_absolute(path) {
            path.to_owned()
        } else {
            self.path.as_ref()?.parent()?.join(path)
        })
    }
    /// Source geometry before entity rotation and scale, for shared export assets.
    pub fn imported_model_source(
        &self,
        entity: &EntityNode,
    ) -> Option<std::rc::Rc<map_model::entity_model::EntityModel>> {
        let named = self
            .imported_model_path(entity)?
            .to_string_lossy()
            .into_owned();
        self.model_store.cached_model(&named)
    }

    /// Loaded model in entity-local map axes, with the entity's scale and rotation baked.
    pub fn imported_model(
        &self,
        entity: &EntityNode,
    ) -> Option<std::rc::Rc<map_model::entity_model::EntityModel>> {
        self.models.get(&key(entity)?).cloned()
    }
    /// Collect all dependencies in one pass. Each imported variant is loaded once,
    /// even if the same model occurs many times. Keep tree order for skin indices.
    pub(super) fn refresh_instance_models(&mut self, include_defaults: bool) {
        let mut wanted = Vec::new();
        let mut used = HashSet::new();
        let mut specs = HashSet::new();
        let mut has_points = false;
        if let Some(definitions) = self.definitions.as_ref().filter(|_| include_defaults) {
            specs.extend(
                definitions
                    .all()
                    .iter()
                    .filter_map(|d| d.model.as_ref()?.default_model_specification().ok())
                    .filter(|s| !s.path.as_os_str().is_empty()),
            );
        }
        node::visit_point_entities(&self.tree.world, |_, entity, _| {
            has_points = true;
            if let Some(spec) = self
                .definitions
                .as_ref()
                .and_then(|defs| defs.find(entity.classname()?))
                .and_then(|d| d.model.as_ref())
                .and_then(|m| m.resolve(&entity.properties).ok())
                .filter(|s| !s.path.as_os_str().is_empty())
            {
                specs.insert(spec);
            }
            if let Some(key) = key(entity) {
                if used.contains(&key) {
                    return;
                }
                if let Some(path) = self.imported_model_path(entity) {
                    used.insert(key.clone());
                    let properties = if self.models.contains_key(&key) {
                        Vec::new()
                    } else {
                        entity
                            .properties
                            .iter()
                            .filter(|(k, _)| matches!(k.as_str(), "modelscale" | "angles"))
                            .cloned()
                            .collect()
                    };
                    wanted.push((key, path, properties));
                }
            }
        });
        if has_points {
            self.load_builtin_sprites();
        }
        self.load_definition_models(specs);
        let before = self.models.len();
        self.models
            .retain(|key, _| !key.starts_with("#import/") || used.contains(key));
        if self.models.len() != before {
            self.models_revision = self.models_revision.wrapping_add(1);
        }
        for (key, path, properties) in wanted {
            let named = path.to_string_lossy().into_owned();
            if let Some(model) = self.models.get(&key).cloned() {
                self.register_model_skins(&named, &model);
                continue;
            }
            let Some(raw) = self.model_store.model(&named) else {
                continue;
            };
            let property = |name: &str| {
                properties
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.as_str())
            };
            let values: Vec<f64> = property("modelscale")
                .unwrap_or("1")
                .split_whitespace()
                .map(|s| s.parse())
                .collect::<Result<Vec<_>, _>>()
                .unwrap_or_default();
            let scale = match values.as_slice() {
                [s] => Vec3d::new(*s, *s, *s),
                [x, y, z] => Vec3d::new(*x, *y, *z),
                _ => {
                    crate::complain!("Invalid imported model scale");
                    continue;
                }
            };
            if [scale.x(), scale.y(), scale.z()]
                .iter()
                .any(|v| !v.is_finite() || v.abs() < 1e-9)
            {
                crate::complain!("Imported model scale must be finite and nonzero");
                continue;
            }
            let info = map_model::entity_rotation::RotationInfo {
                kind: map_model::entity_rotation::RotationType::Euler,
                property_key: "angles".into(),
                usage: map_model::entity_rotation::RotationUsage::Allowed,
            };
            let rotation = map_model::entity_rotation::rotation(&properties, &info);
            let mut model = (*raw).clone();
            for triangle in &mut model.triangles {
                triangle.normals = triangle.normals.map(|normals| {
                    normals.map(|n| {
                        geometry_math::vec::normalize(
                            rotation
                                * Vec3d::new(
                                    n.x() / scale.x(),
                                    n.y() / scale.y(),
                                    n.z() / scale.z(),
                                ),
                        )
                    })
                });
                for p in &mut triangle.positions {
                    *p = rotation
                        * Vec3d::new(p.x() * scale.x(), p.y() * scale.y(), p.z() * scale.z())
                }
            }
            if model
                .triangles
                .iter()
                .flat_map(|t| t.positions)
                .any(|p| ![p.x(), p.y(), p.z()].iter().all(|v| v.is_finite()))
            {
                crate::complain!("Imported model transform produces non-finite positions");
                continue;
            }
            if scale.x() * scale.y() * scale.z() < 0.0 {
                for t in &mut model.triangles {
                    t.positions.swap(1, 2);
                    t.uv.swap(1, 2);
                    if let Some(normals) = &mut t.normals {
                        normals.swap(1, 2);
                    }
                }
            }
            if let Some(first) = model.triangles.first() {
                model.bounds = Bbox3d::new(first.positions[0], first.positions[0]);
                for t in &model.triangles {
                    for p in t.positions {
                        model.bounds = model.bounds.merged_with_point(p)
                    }
                }
            }
            self.register_model_skins(&named, &model);
            self.models.insert(key, std::rc::Rc::new(model));
            self.models_revision = self.models_revision.wrapping_add(1);
        }
    }
}

#[cfg(test)]
thread_local! {
    static BUNDLE_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How to tell that a model already copied is still the same.
#[derive(Clone, Copy)]
pub(super) enum BundleCheck {
    /// By reading every file on both sides, for a save.
    Contents,
    /// By the length and time of every file on both sides, for a backup.
    Stamps,
}

/// The length and modification time of a file.
type FileStamp = (u64, std::time::SystemTime);

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

/// Where a backup put a model, and every file of it on both sides as it was then.
pub(super) struct BackedUpModel {
    model: std::path::PathBuf,
    files: Vec<(std::path::PathBuf, FileStamp)>,
}

fn copy_model_bundle(source: &Path, folder: &Path) -> Result<std::path::PathBuf, String> {
    copy_model_files(source, folder).map(|(model, _)| model)
}

/// A file of a model, named relative to its folder, as it was before it was read.
type SourceFile = (std::path::PathBuf, Option<FileStamp>);

fn copy_model_files(
    source: &Path,
    folder: &Path,
) -> Result<(std::path::PathBuf, Vec<SourceFile>), String> {
    #[cfg(test)]
    BUNDLE_COPIES.with(|n| n.set(n.get() + 1));
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let parent = source.parent().ok_or("Model has no parent folder")?;
    if std::fs::metadata(&source).map_err(|e| e.to_string())?.len() > 256 * 1024 * 1024 {
        return Err("Model exceeds 256 MiB".into());
    }
    let stamp = file_stamp(&source);
    let bytes = std::fs::read(&source).map_err(|e| e.to_string())?;
    let file = source.file_name().ok_or("Model has no file name")?;
    let mut files = std::collections::BTreeMap::new();
    let mut stamps = vec![(std::path::PathBuf::from(file), stamp)];
    let mut missing = None;
    if source
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("obj"))
    {
        let mut sibling = |name: &str| {
            let path = parent.join(name).canonicalize().ok();
            let Some(path) = path.filter(|p| p.starts_with(parent)) else {
                missing = Some(format!(
                    "Model dependency is missing or outside its folder: {name}"
                ));
                return None;
            };
            let stamp = file_stamp(&path);
            match std::fs::read(&path) {
                Ok(data) => {
                    let name = path.strip_prefix(parent).unwrap().to_owned();
                    stamps.push((name.clone(), stamp));
                    files.insert(name, data.clone());
                    Some(data)
                }
                Err(e) => {
                    missing = Some(e.to_string());
                    None
                }
            }
        };
        map_model::obj_model::read(&bytes, &mut sibling).map_err(|e| e.to_string())?;
        if let Some(error) = missing {
            return Err(error);
        }
    } else {
        map_model::glb_model::read(&bytes)?;
    }
    // The parsers above borrow the source bytes. We now own the only
    // remaining use, so even a large GLB needs just one input buffer.
    files.insert(file.into(), bytes);
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (name, bytes) in &files {
        name.hash(&mut hasher);
        bytes.hash(&mut hasher)
    }
    let destination = folder
        .join(".heron-brush/models")
        .join(format!("{:016x}", hasher.finish()));
    if destination.exists() {
        for (name, bytes) in &files {
            let path = destination.join(name);
            // A copy that was interrupted, or a file someone deleted: the folder is named
            // after its contents, so what belongs there is known.
            if !path.exists() {
                crate::godot_live::atomic_write(&path, bytes).map_err(|e| e.to_string())?;
                continue;
            }
            let matches = std::fs::File::open(path).is_ok_and(|mut existing| {
                use std::io::Read;
                let mut scratch = [0u8; 16384];
                for chunk in bytes.chunks(scratch.len()) {
                    let buffer = &mut scratch[..chunk.len()];
                    if existing.read_exact(buffer).is_err() || buffer != chunk {
                        return false;
                    }
                }
                matches!(existing.read(&mut scratch[..1]), Ok(0))
            });
            if !matches {
                return Err(
                    "Imported asset folder contains different files; it was retained".into(),
                );
            }
        }
    } else {
        // Every file arrives whole, and a missing one is filled in next time.
        for (name, bytes) in &files {
            crate::godot_live::atomic_write(&destination.join(name), bytes)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok((destination.join(file), stamps))
}

/// Replaces each `_heron_model` reference under `nodes` that `rewrite` has a new value for.
fn rewrite_model_references(nodes: &mut [Node], rewrite: &dyn Fn(&str) -> Option<String>) {
    for node in nodes {
        let children = match &mut node.kind {
            NodeKind::Entity(entity) => {
                if let Some(value) = entity.property(PROPERTY).and_then(rewrite) {
                    entity.set_property(PROPERTY, value);
                }
                &mut entity.children
            }
            NodeKind::Group(group) => &mut group.children,
            NodeKind::Layer(layer) => &mut layer.children,
            _ => continue,
        };
        rewrite_model_references(children, rewrite);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copying_an_imported_model_to_another_map_keeps_the_original_asset() {
        let root =
            std::env::temp_dir().join(format!("heron-model-clipboard-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        let root = root.canonicalize().unwrap();
        let small = b"v 0 0 0\nv 32 0 0\nv 0 32 0\nf 1 2 3\n";
        std::fs::write(root.join("a/model.obj"), small).unwrap();
        std::fs::write(
            root.join("b/model.obj"),
            b"v 0 0 0\nv 128 0 0\nv 0 128 0\nf 1 2 3\n",
        )
        .unwrap();
        let mut source = Document::new(WorldBounds::default());
        source.save_as(root.join("a/level.map")).unwrap();
        source
            .import_model(&root.join("a/model.obj"), Vec3d::zero())
            .unwrap();
        let text = source.copy_selection().unwrap();

        let pasted_path = |doc: &mut Document| {
            assert_eq!(doc.paste_at(&text, None), 1);
            let (_, entity) = doc.selected_entity().unwrap();
            let entity = entity.clone();
            (
                entity.property(PROPERTY).map(str::to_owned),
                doc.imported_model_path(&entity),
            )
        };

        // Another saved map with its own model.obj next to it.
        let mut other = Document::new(WorldBounds::default());
        other.save_as(root.join("b/level.map")).unwrap();
        let (_, path) = pasted_path(&mut other);
        assert_eq!(path.as_deref(), Some(root.join("a/model.obj").as_path()));

        // A map not saved yet.
        let mut unsaved = Document::new(WorldBounds::default());
        let (_, path) = pasted_path(&mut unsaved);
        assert_eq!(path.as_deref(), Some(root.join("a/model.obj").as_path()));

        // The same map keeps its relative reference.
        let (reference, _) = pasted_path(&mut source);
        assert_eq!(reference.as_deref(), Some("model.obj"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_as_rebases_visible_deleted_and_redo_only_model_history() {
        for state in ["visible", "deleted", "redo"] {
            let root = std::env::temp_dir().join(format!(
                "heron-save-as-history-{}-{state}",
                std::process::id()
            ));
            std::fs::create_dir_all(root.join("old")).unwrap();
            std::fs::create_dir_all(root.join("new")).unwrap();
            let root = root.canonicalize().unwrap();
            std::fs::write(
                root.join("old/model.obj"),
                b"v 0 0 0\nv 32 0 0\nv 0 32 0\nf 1 2 3\n",
            )
            .unwrap();
            let mut doc = Document::new(WorldBounds::default());
            doc.save_as(root.join("old/level.map")).unwrap();
            let id = doc
                .import_model(&root.join("old/model.obj"), Vec3d::zero())
                .unwrap();
            assert_eq!(
                doc.selected_entity().unwrap().1.property(PROPERTY),
                Some("model.obj")
            );
            match state {
                "deleted" => {
                    doc.delete_selection();
                }
                "redo" => {
                    doc.undo().unwrap();
                }
                _ => {}
            }
            doc.save_as(root.join("new/level.map")).unwrap();
            match state {
                "deleted" => {
                    doc.undo().unwrap();
                }
                "redo" => {
                    doc.redo().unwrap();
                }
                _ => {
                    doc.undo().unwrap();
                    doc.redo().unwrap();
                }
            }
            let NodeKind::Entity(entity) = &node::find_node(doc.tree_world(), id).unwrap().kind
            else {
                panic!("model")
            };
            assert!(
                doc.imported_model_path(entity).unwrap().is_file(),
                "{state}"
            );
            assert!(doc.imported_model(entity).is_some(), "{state}");
            doc.save().unwrap();
            std::fs::remove_dir_all(root.join("old")).unwrap();
            let reopened =
                Document::open(root.join("new/level.map"), WorldBounds::default()).unwrap();
            assert_eq!(reopened.triangles(&Default::default()).len(), 1, "{state}");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn pbr_maps_survive_preview_and_all_glb_export_paths() {
        let root = std::env::var_os("HERON_PBR_OUTPUT")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("heron-pbr-{}", std::process::id()))
            });
        std::fs::create_dir_all(&root).unwrap();
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/editor-checks/fixtures/pbr.glb"
        ));
        let source = map_model::glb_model::read(bytes).unwrap();
        std::fs::write(root.join("source.glb"), bytes).unwrap();
        let mut doc = Document::new(WorldBounds::default());
        doc.import_model(&root.join("source.glb"), Vec3d::zero())
            .unwrap();
        let triangles = doc.triangles(&Default::default());
        assert_eq!(triangles.len(), 2);
        assert_ne!(triangles[0].material, triangles[1].material);
        for t in triangles {
            let m = &doc.materials().materials()[t.material.unwrap()];
            assert!(m.model_pbr.is_some());
            assert!(m.normal_map.is_some());
        }
        let snapshot =
            serde_json::to_string(&doc.export_snapshot(&root.join("unsaved.map"))).unwrap();
        let isolated =
            Document::from_export_snapshot(serde_json::from_str(&snapshot).unwrap()).unwrap();
        for target in crate::export::Target::ALL {
            let options = crate::export::Options {
                target,
                name: "pbr".into(),
                ..Default::default()
            };
            let directory = root.join(format!("{target:?}"));
            let (report, files) = crate::export::export_files(&doc, &directory, &options)
                .unwrap_or_else(|e| panic!("{target:?}: {e}"));
            assert_eq!(report.triangles, 2, "{target:?}");
            let (_, replica) =
                crate::export::export_files(&isolated, &directory, &options).unwrap();
            fn file_bytes(content: &crate::export::Contents) -> &[u8] {
                match content {
                    crate::export::Contents::Text(s) => s.as_bytes(),
                    crate::export::Contents::Bytes(b) => b,
                }
            }
            assert_eq!(
                files.len(),
                replica.len(),
                "{target:?}: snapshot file count"
            );
            for ((path, data), (replica_path, replica_data)) in files.iter().zip(&replica) {
                assert_eq!(path, replica_path, "{target:?}: snapshot asset path");
                assert_eq!(
                    file_bytes(data),
                    file_bytes(replica_data),
                    "{target:?}: snapshot asset bytes at {}",
                    path.display()
                );
            }
            for (path, data) in files {
                let data = match data {
                    crate::export::Contents::Text(s) => s.into_bytes(),
                    crate::export::Contents::Bytes(b) => b,
                };
                if path.extension().is_some_and(|e| e == "glb") {
                    let loaded = map_model::glb_model::read(&data).unwrap();
                    assert_eq!(
                        loaded.pbr, source.pbr,
                        "{target:?}: maps or factors changed"
                    );
                }
                if std::env::var_os("HERON_PBR_OUTPUT").is_some() {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, data).unwrap();
                }
            }
        }
        if std::env::var_os("HERON_PBR_OUTPUT").is_some() {
            std::fs::write(root.join("Godot/source.glb"), bytes).unwrap();
            std::fs::write(root.join("Godot/project.godot"),"config_version=5\n[application]\nconfig/name=\"Heron PBR check\"\n[rendering]\nrenderer/rendering_method=\"gl_compatibility\"\n").unwrap();
        } else {
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn material_modes_survive_all_generated_glb_paths() {
        let output = std::env::var_os("HERON_MATERIAL_MODES_OUTPUT");
        let root = output.as_ref().map(PathBuf::from).unwrap_or_else(|| {
            std::env::temp_dir().join(format!("heron-material-modes-{}", std::process::id()))
        });
        std::fs::create_dir_all(&root).unwrap();
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/editor-checks/fixtures/material_modes.glb"
        ));
        let source = map_model::glb_model::read(bytes).unwrap();
        std::fs::write(root.join("source.glb"), bytes).unwrap();
        let mut doc = Document::new(WorldBounds::default());
        doc.import_model(&root.join("source.glb"), Vec3d::zero())
            .unwrap();
        let mut checked = 0;
        for target in crate::export::Target::ALL {
            let options = crate::export::Options {
                target,
                name: "modes".into(),
                ..Default::default()
            };
            let (report, files) =
                crate::export::export_files(&doc, &root.join(format!("{target:?}")), &options)
                    .unwrap();
            assert_eq!(report.triangles, 6, "{target:?}");
            if target == crate::export::Target::Unity {
                assert!(
                    files.iter().any(|(path, _)| path
                        .file_name()
                        .is_some_and(|name| name == "HeronBrushPbr.shader")),
                    "Two-sided Unity materials require their exported shader"
                );
            }
            for (path, data) in files {
                let data = match data {
                    crate::export::Contents::Bytes(bytes) => bytes,
                    crate::export::Contents::Text(text) => text.into_bytes(),
                };
                if output.is_some() {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(&path, &data).unwrap();
                }
                if !path.extension().is_some_and(|extension| extension == "glb") {
                    continue;
                }
                let loaded = map_model::glb_model::read(&data).unwrap();
                assert_eq!(
                    loaded.pbr, source.pbr,
                    "{target:?}: source material rules or PBR changed"
                );
                assert_eq!(
                    loaded.skins().collect::<Vec<_>>(),
                    source.skins().collect::<Vec<_>>(),
                    "{target:?}: alpha gradient changed"
                );
                checked += 1;
            }
        }
        assert!(checked > 0, "No GLB assets were checked");
        if output.is_some() {
            std::fs::write(root.join("Godot/source.glb"), bytes).unwrap();
            std::fs::write(root.join("Godot/project.godot"),
                "config_version=5\n[application]\nconfig/name=\"Heron material modes\"\n[rendering]\nrenderer/rendering_method=\"gl_compatibility\"\n").unwrap();
        } else {
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_missing_model_does_not_stop_the_map_from_being_saved() {
        let root = std::env::temp_dir().join(format!("heron-missing-model-{}", std::process::id()));
        for folder in ["a", "b", "models"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let obj = "v 0 0 0\nv 32 0 0\nv 0 32 0\nf 1 2 3\n";
        let (gone, kept) = (root.join("models/gone.obj"), root.join("models/kept.obj"));
        std::fs::write(&gone, obj).unwrap();
        std::fs::write(&kept, obj).unwrap();
        let references = |doc: &Document| {
            node::point_entities_by_layer(&doc.tree.world)
                .iter()
                .map(|(_, e, _)| e.property(PROPERTY).unwrap().to_owned())
                .collect::<Vec<_>>()
        };

        // An unsaved map holds absolute references.
        let mut d = Document::new(Default::default());
        d.import_model(&gone, Vec3d::zero()).unwrap();
        d.import_model(&kept, Vec3d::zero()).unwrap();
        std::fs::remove_file(&gone).unwrap();
        d.save_as(root.join("a/level.map")).unwrap();
        assert_eq!(d.save_warnings().len(), 1);
        assert!(d.save_warnings()[0].contains("gone.obj"));
        let after = references(&d);
        assert_eq!(Path::new(&after[0]), gone);
        assert!(root.join("a").join(&after[1]).is_file(), "{after:?}");

        // Saved elsewhere with its copied model gone, a relative reference still names
        // the place the model was in, so putting the file back repairs the map.
        let copied = root.join("a").join(&after[1]);
        std::fs::remove_file(&copied).unwrap();
        d.save_as(root.join("b/level.map")).unwrap();
        let after = references(&d);
        assert_eq!(Path::new(&after[1]), copied);
        let reopened = Document::open(root.join("b/level.map"), Default::default()).unwrap();
        assert_eq!(references(&reopened), after);

        // The numbered backups go through the same step.
        assert!(d.backup_snapshot(&root.join("models/backup.map")).is_ok());

        // With the files back, the next save elsewhere copies both and has nothing to say.
        std::fs::write(&gone, obj).unwrap();
        std::fs::write(&copied, obj).unwrap();
        std::fs::create_dir(root.join("c")).unwrap();
        d.save_as(root.join("c/level.map")).unwrap();
        assert!(d.save_warnings().is_empty());
        for reference in references(&d) {
            assert!(root.join("c").join(reference).is_file());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_interrupted_model_copy_is_completed() {
        let root = std::env::temp_dir().join(format!("heron-half-model-{}", std::process::id()));
        std::fs::create_dir_all(root.join("map")).unwrap();
        let source = root.join("box.obj");
        std::fs::write(
            &source,
            "mtllib box.mtl\nv 0 0 0\nv 32 0 0\nv 0 32 0\nf 1 2 3\n",
        )
        .unwrap();
        std::fs::write(root.join("box.mtl"), "newmtl plain\n").unwrap();
        let copied = copy_model_bundle(&source, &root.join("map")).unwrap();
        let library = copied.with_file_name("box.mtl");
        std::fs::remove_file(&library).unwrap();
        assert_eq!(
            copy_model_bundle(&source, &root.join("map")).unwrap(),
            copied
        );
        assert_eq!(std::fs::read(&library).unwrap(), b"newmtl plain\n");
        // A file with other contents is still someone's, and is kept.
        std::fs::write(&library, b"edited").unwrap();
        assert!(copy_model_bundle(&source, &root.join("map")).is_err());
        assert_eq!(std::fs::read(&library).unwrap(), b"edited");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_backup_reads_a_model_again_only_when_a_file_of_it_changed() {
        let root = super::super::tests::FixtureFolder::new("backup-models");
        let backups = root.join("backups");
        std::fs::create_dir(&backups).unwrap();
        let source = root.join("box.obj");
        let library = root.join("box.mtl");
        let shape = "mtllib box.mtl\nv 0 0 0\nv 32 0 0\nv 0 32 0\nf 1 2 3\n";
        std::fs::write(&source, shape).unwrap();
        std::fs::write(&library, "newmtl plain\n").unwrap();
        let mut d = Document::new(Default::default());
        d.import_model(&source, Vec3d::zero()).unwrap();
        let back_up = |name: &str| {
            BUNDLE_COPIES.set(0);
            let path = backups.join(name);
            d.save_copy_to(&path).unwrap();
            let saved = Document::open(&path, Default::default()).unwrap();
            let (_, entity, _) = node::point_entities_by_layer(saved.tree_world())[0];
            let model = saved.imported_model_path(entity).unwrap();
            assert!(model.is_file());
            (BUNDLE_COPIES.get(), model)
        };
        let (copies, first) = back_up("1.map");
        assert_eq!(copies, 1);
        assert_eq!(back_up("2.map"), (0, first.clone()));

        // A file of the copy that is gone is put back.
        let copied_library = first.with_file_name("box.mtl");
        std::fs::remove_file(&copied_library).unwrap();
        assert_eq!(back_up("3.map"), (1, first.clone()));
        assert!(copied_library.is_file());
        assert_eq!(back_up("4.map").0, 0);

        // A changed material library is a new model beside the old one.
        std::fs::write(&library, "newmtl plain\nKd 1 0 0\n").unwrap();
        let (copies, second) = back_up("5.map");
        assert_eq!(copies, 1);
        assert_ne!(second, first);
        assert_eq!(back_up("6.map"), (0, second));
    }

    #[test]
    fn save_as_processes_each_imported_bundle_once() {
        let root =
            std::env::temp_dir().join(format!("heron-save-instances-{}", std::process::id()));
        std::fs::create_dir_all(root.join("new")).unwrap();
        let model = root.join("box.obj");
        std::fs::write(&model, "v 0 0 0\nv 32 0 0\nv 0 32 0\nf 1 2 3\n").unwrap();
        let mut d = Document::new(Default::default());
        for i in 0..100 {
            d.import_model(&model, Vec3d::new(i as f64, 0., 0.))
                .unwrap();
        }
        let path = root.join("new/level.map");
        BUNDLE_COPIES.set(0);
        d.save_as(&path).unwrap();
        assert_eq!(BUNDLE_COPIES.get(), 1);
        let reopened = Document::open(&path, Default::default()).unwrap();
        assert_eq!(reopened.to_map_text(), d.to_map_text());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn repeated_models_share_assets_without_changing_world_vertices() {
        let root = std::env::var_os("HERON_INSTANCE_OUTPUT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("heron-instance-{}", std::process::id()))
            });
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("model.obj"),
            "v 0 0 0\nv 32 0 0\nv 0 32 16\nvn 1 1 1\nf 1//1 2//1 3//1\n",
        )
        .unwrap();
        let mut doc = Document::new(WorldBounds::default());
        let mut expected = Vec::new();
        let mut expected_normals = Vec::new();
        for (origin, angles, scale) in [
            (Vec3d::new(0., 0., 0.), "0 0 0", "1"),
            (Vec3d::new(256., 64., 32.), "20 35 10", "2 3 4"),
            (Vec3d::new(-128., 256., 64.), "-35 120 45", "0.5 2 1"),
        ] {
            let id = doc.import_model(&root.join("model.obj"), origin).unwrap();
            doc.set_entity_property(id, "angles", angles);
            doc.set_entity_property(id, "modelscale", scale);
            let model = doc
                .imported_model(doc.selected_entity().unwrap().1)
                .unwrap();
            expected_normals.extend(model.triangles.iter().flat_map(|t| t.normals.unwrap()));
            expected.extend(
                model
                    .triangles
                    .iter()
                    .flat_map(|t| t.positions.map(|p| p + origin)),
            );
        }
        let mut map = scene_export::map::parse(&doc.to_map_text(), "instances.map").unwrap();
        let options = crate::export::Options::default();
        let mut settings = options.settings(&root);
        crate::imported_export::prepare(&doc, &mut map, &mut settings).unwrap();
        let built = scene_export::builder::build_level(
            &map,
            &Default::default(),
            &settings,
            &Default::default(),
        );
        assert_eq!(built.meshes.len(), 1);
        let mut actual = Vec::new();
        for entity in built.level.entities.iter().filter(|e| e.mesh.is_some()) {
            let mesh = map_model::glb_model::read(&built.meshes[0].bytes).unwrap();
            let t = &entity.transform;
            let basis = scene_export::scene::scale_basis(
                scene_export::scene::basis_from_euler_yxz(scene_export::math::Vec3::from_array(
                    t.rotation_yxz,
                )),
                scene_export::math::Vec3::from_array(t.scale),
            );
            for triangle in mesh.triangles {
                for p in triangle.positions {
                    // GLB reader converts Y-up to map axes, undo that before applying the exported transform.
                    let p = [p.x(), p.z(), -p.y()];
                    let q: [f64; 3] = std::array::from_fn(|row| {
                        (0..3).map(|col| basis[row * 3 + col] * p[col]).sum::<f64>()
                            + t.translation[row]
                    });
                    actual.push(Vec3d::new(q[2], q[0], q[1]) / settings.scale_factor);
                }
            }
        }
        assert_eq!(actual.len(), expected.len());
        for p in &expected {
            assert!(
                actual
                    .iter()
                    .any(|q| geometry_math::vec::length(*q - *p) < 1e-4),
                "missing world vertex {p:?}; got {actual:?}"
            );
        }
        let mut many = scene_export::map::parse(&doc.to_map_text(), "many.map").unwrap();
        let template = map
            .entities
            .iter()
            .find(|e| e.external_asset.is_some())
            .unwrap()
            .clone();
        many.entities.retain(|e| e.classname() == "worldspawn");
        for i in 0..20 {
            let mut entity = template.clone();
            let offset = scene_export::math::Vec3::new(i as f64 * 128., i as f64 * 64., 0.);
            entity.properties.insert(
                "origin".into(),
                format!("{} {} {}", offset.x, offset.y, offset.z),
            );
            for surface in &mut entity.external_surfaces {
                for v in &mut surface.vertices {
                    v.position += offset;
                }
            }
            many.entities.push(entity);
        }
        let shared = scene_export::builder::build_level(
            &many,
            &Default::default(),
            &settings,
            &Default::default(),
        );
        assert_eq!(shared.meshes.len(), 1);
        assert_eq!(shared.stats.triangles, 20);
        for entity in &mut many.entities {
            entity.external_asset = None;
        }
        let baked = scene_export::builder::build_level(
            &many,
            &Default::default(),
            &settings,
            &Default::default(),
        );
        let shared_bytes = shared.meshes.iter().map(|m| m.bytes.len()).sum::<usize>();
        let baked_bytes = baked.meshes.iter().map(|m| m.bytes.len()).sum::<usize>();
        assert!(shared_bytes * 10 < baked_bytes);
        println!(
            "20 instances: {} -> {} mesh files, {baked_bytes} -> {shared_bytes} mesh bytes",
            baked.meshes.len(),
            shared.meshes.len()
        );
        for target in crate::export::Target::ALL {
            let options = crate::export::Options {
                target,
                name: "instances".into(),
                ..Default::default()
            };
            let directory = root.join(format!("{target:?}"));
            let (report, files) = crate::export::export_files(&doc, &directory, &options)
                .unwrap_or_else(|e| panic!("{target:?}: {e}"));
            assert_eq!(report.triangles, 3, "{target:?}");
            if target == crate::export::Target::Godot {
                assert!(
                    files
                        .iter()
                        .any(|(p, _)| p.extension().is_some_and(|e| e == "png")),
                    "Godot must receive imported skin PNGs"
                );
            }
            let meshes = files
                .iter()
                .filter(|(p, _)| p.extension().is_some_and(|e| e == "obj" || e == "glb"))
                .count();
            if !matches!(target, crate::export::Target::Gltf) {
                assert_eq!(meshes, 1, "{target:?}");
            }
            for (path, contents) in files {
                let bytes = match contents {
                    crate::export::Contents::Text(s) => s.into_bytes(),
                    crate::export::Contents::Bytes(b) => b,
                };
                if matches!(
                    target,
                    crate::export::Target::Glb | crate::export::Target::Gltf
                ) && path.extension().is_some_and(|e| e == "glb" || e == "gltf")
                {
                    let json: serde_json::Value = if target == crate::export::Target::Glb {
                        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
                        serde_json::from_slice(&bytes[20..20 + len]).unwrap()
                    } else {
                        serde_json::from_slice(&bytes).unwrap()
                    };
                    assert_eq!(json["meshes"].as_array().unwrap().len(), 1);
                    assert_eq!(
                        json["nodes"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|n| !n["mesh"].is_null())
                            .count(),
                        3
                    );
                    if target == crate::export::Target::Glb {
                        let loaded = map_model::glb_model::read(&bytes).unwrap();
                        for p in &expected {
                            assert!(
                                loaded
                                    .triangles
                                    .iter()
                                    .flat_map(|t| t.positions)
                                    .any(|q| geometry_math::vec::length(q - *p / options.scale)
                                        < 1e-5)
                            );
                        }
                    }
                }
                if std::env::var_os("HERON_INSTANCE_OUTPUT").is_some()
                    && target == crate::export::Target::Godot
                {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, bytes).unwrap();
                }
            }
        }
        if std::env::var_os("HERON_INSTANCE_OUTPUT").is_some() {
            let expected = expected
                .into_iter()
                .map(|p| {
                    [
                        p.y() * settings.scale_factor,
                        p.z() * settings.scale_factor,
                        p.x() * settings.scale_factor,
                    ]
                })
                .collect::<Vec<_>>();
            std::fs::write(
                root.join("Godot/expected.json"),
                serde_json::to_vec(&serde_json::json!({"vertices":expected,"normals":expected_normals.iter().map(|n|[n.y(),n.z(),n.x()]).collect::<Vec<_>>()})).unwrap(),
            )
            .unwrap();
            std::fs::write(root.join("Godot/project.godot"),"config_version=5\n[application]\nconfig/name=\"Heron instances check\"\n[rendering]\nrenderer/rendering_method=\"gl_compatibility\"\n").unwrap();
        } else {
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn multiple_materials_and_smooth_normals_survive_transforms_and_export_roundtrips() {
        let root = std::env::temp_dir().join(format!("heron-multi-import-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("mesh.obj"), "mtllib mesh.mtl\nv 0 0 0\nv 32 0 0\nv 0 32 0\nv 32 32 0\nvn 0 0 1\nvn 1 1 1\nusemtl red\nf 1//1 2//2 3//1\nusemtl green\nf 2//2 4//1 3//1\n").unwrap();
        std::fs::write(
            root.join("mesh.mtl"),
            "newmtl red\nKd 1 0 0\nnewmtl green\nKd 0 1 0\n",
        )
        .unwrap();
        let mut doc = Document::new(WorldBounds::default());
        let id = doc
            .import_model(&root.join("mesh.obj"), Vec3d::zero())
            .unwrap();
        doc.set_entity_property(id, "modelscale", "-2 3 4");
        let model = doc
            .imported_model(doc.selected_entity().unwrap().1)
            .unwrap();
        let expected = geometry_math::vec::normalize(Vec3d::new(-0.5, 1.0 / 3.0, 0.25));
        assert!(
            geometry_math::vec::length(model.triangles[0].normals.unwrap()[2] - expected) < 1e-9
        );
        let rendered = doc.triangles(&Default::default());
        assert_eq!(rendered.len(), 2);
        assert_ne!(rendered[0].material, rendered[1].material);
        for (actual, expected) in rendered[0]
            .corner_normals
            .unwrap()
            .into_iter()
            .zip(model.triangles[0].normals.unwrap())
        {
            assert!(geometry_math::vec::length(actual - expected) < 1e-9);
        }
        let mut map = scene_export::map::parse(&doc.to_map_text(), "test.map").unwrap();
        let mut settings = scene_export::settings::Settings::default();
        crate::imported_export::prepare(&doc, &mut map, &mut settings).unwrap();
        let surfaces = &map
            .entities
            .iter()
            .find(|e| e.get("_heron_model").is_some())
            .unwrap()
            .external_surfaces;
        assert_eq!(surfaces.len(), 2);
        assert_eq!(settings.generated_materials.len(), 2);
        assert!((surfaces[0].vertices[2].normal.x - expected.x()).abs() < 1e-9);
        for target in crate::export::Target::ALL {
            let options = crate::export::Options {
                target,
                name: "multi".into(),
                ..Default::default()
            };
            let (report, files) = crate::export::export_files(&doc, &root.join("export"), &options)
                .unwrap_or_else(|e| panic!("{target:?}: {e}"));
            assert_eq!(report.triangles, 2, "{target:?}");
            let files = files
                .into_iter()
                .map(|(p, b)| {
                    (
                        p,
                        match b {
                            crate::export::Contents::Text(s) => s.into_bytes(),
                            crate::export::Contents::Bytes(b) => b,
                        },
                    )
                })
                .collect::<Vec<_>>();
            if let Some((_, bytes)) = files
                .iter()
                .find(|(p, _)| p.extension().is_some_and(|e| e == "glb"))
            {
                let roundtrip = map_model::glb_model::read(bytes).unwrap();
                assert_eq!(roundtrip.extra_skins.len(), 1, "{target:?}");
                assert!(roundtrip.triangles.iter().all(|t| t.normals.is_some()));
                // Engine meshes use the common export axes; the portable writer
                // uses the editor's own glTF axis conversion.
                let expected = if target == crate::export::Target::Glb {
                    expected
                } else {
                    Vec3d::new(expected.y(), -expected.x(), expected.z())
                };
                assert!(
                    roundtrip
                        .triangles
                        .iter()
                        .flat_map(|t| t.normals.unwrap())
                        .any(|n| geometry_math::vec::length(n - expected) < 1e-5),
                    "{target:?}: exported normals {:?}",
                    roundtrip
                        .triangles
                        .iter()
                        .map(|t| t.normals)
                        .collect::<Vec<_>>()
                );
            }
            if let Some((_, bytes)) = files
                .iter()
                .find(|(p, _)| p.extension().is_some_and(|e| e == "obj"))
            {
                let mut sibling = |name: &str| {
                    files
                        .iter()
                        .find(|(p, _)| p.ends_with(name))
                        .map(|(_, b)| b.clone())
                };
                let roundtrip = map_model::obj_model::read(bytes, &mut sibling).unwrap();
                assert_eq!(roundtrip.extra_skins.len(), 1, "{target:?}");
                assert!(roundtrip.triangles.iter().all(|t| t.normals.is_some()));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn model_copy_roundtrip_transform_and_undo_preserve_sources_and_all_exports() {
        let root = std::env::temp_dir().join(format!("heron-import-{}", std::process::id()));
        let source = root.join("source");
        let project = root.join("project");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let obj = b"v 0 0 0\nv 32 0 0\nv 0 32 0\nf 1 2 3\n";
        std::fs::write(source.join("triangle.obj"), obj).unwrap();
        let mut doc = Document::new(WorldBounds::default());
        doc.path = Some(project.join("level.map"));
        let before = doc.to_map_text();
        let id = doc
            .import_model_copy(&source.join("triangle.obj"), Vec3d::new(64., 0., 0.))
            .unwrap();
        let inserted = doc.to_map_text();
        assert!(inserted.contains(".heron-brush/models/"));
        assert!(!inserted.contains(source.to_str().unwrap()));
        assert_eq!(doc.triangles(&Default::default()).len(), 1);
        assert!(doc.undo().is_some());
        assert_eq!(doc.to_map_text(), before);
        assert!(doc.redo().is_some());
        assert_eq!(doc.to_map_text(), inserted);
        doc.select_only(id);
        doc.set_entity_property(id, "angles", "0 90 0");
        doc.set_entity_property(id, "modelscale", "2");
        let entity = doc.selected_entity().unwrap().1;
        let model = doc.imported_model(entity).unwrap();
        assert!((model.bounds.max.y() - 64.).abs() < 1e-6);
        std::fs::write(project.join("level.map"), doc.to_map_text()).unwrap();
        let loaded = Document::open(project.join("level.map"), WorldBounds::default()).unwrap();
        assert_eq!(loaded.triangles(&Default::default()).len(), 1);
        for target in crate::export::Target::ALL {
            let options = crate::export::Options {
                target,
                name: "imported".into(),
                ..Default::default()
            };
            let (report, files) =
                crate::export::export_files(&loaded, &project.join("export"), &options)
                    .unwrap_or_else(|e| panic!("{target:?}: {e}"));
            assert_eq!(report.triangles, 1, "{target:?}");
            assert!(!files.is_empty());
        }
        let moved = root.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        doc.save_as(moved.join("level.map")).unwrap();
        std::fs::remove_dir_all(&project).unwrap();
        let moved_doc = Document::open(moved.join("level.map"), WorldBounds::default()).unwrap();
        assert_eq!(moved_doc.triangles(&Default::default()).len(), 1);
        assert_eq!(std::fs::read(source.join("triangle.obj")).unwrap(), obj);
        std::fs::remove_dir_all(root).unwrap();
    }
}
