//! Document operations for materials.

use map_model::{brush_face::MaterialName, material::Material};
use std::hash::{Hash, Hasher};

use super::{
    brush_node, node, Document, Edit, FaceRef, HashMap, MaterialCollection, MaterialSource, NodeId,
    Path, PathBuf, Vec2f,
};

/// How a new texture directory came to the document.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FolderLoad {
    Library,
    Discovered,
    Explicit,
}

/// Editor helper textures are embedded so maps never depend on a project copy.
pub(super) fn add_special_materials(collection: &mut MaterialCollection) {
    for (name, bytes) in [
        (
            "skip",
            include_bytes!("../../../../assets/textures/special/skip.png").as_slice(),
        ),
        (
            "clip",
            include_bytes!("../../../../assets/textures/special/clip.png").as_slice(),
        ),
        (
            "origin",
            include_bytes!("../../../../assets/textures/special/origin.png").as_slice(),
        ),
    ] {
        if collection.get(name).is_some() {
            continue;
        }
        let image = image::load_from_memory(bytes)
            .expect("embedded helper texture")
            .to_rgba8();
        collection.insert(Material::rgba(
            name.into(),
            PathBuf::from(format!("builtin/special/{name}.png")),
            image.width(),
            image.height(),
            image.into_raw(),
        ));
    }
}

/// Where [`Document::save_material_info`] keeps what it learnt; none in this crate's own
/// tests, which must not write to the user's configuration.
fn material_info_file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(crate::preferences::config_dir().join("material-info.txt"))
}

pub(super) fn initial_materials() -> MaterialCollection {
    let mut collection = MaterialCollection::default();
    add_special_materials(&mut collection);
    collection
}

impl Document {
    /// Remounts game and mod resources and invalidates model/material caches together.
    pub fn reload_game_assets(&mut self) {
        self.game_asset_key = None;
        self.load_entity_models();
    }

    /// Current mount/texture diagnostics, without rescanning the game directory.
    pub fn game_asset_warnings(&self) -> &[String] {
        &self.game_asset_warnings
    }

    pub(super) fn sync_game_assets(&mut self) -> bool {
        let key = crate::preferences::pref(|p| {
            (p.game.clone(), p.game_path.clone(), p.game_mods.clone())
        });
        if self.game_asset_key.as_ref() == Some(&key) {
            return false;
        }
        let path = PathBuf::from(&key.1);
        // Without a game path the profile's own assets folder is still mounted.
        let game = crate::games::current();
        // Said in the console pane only: the MCP server mounts too, and its standard
        // output is the protocol.
        if let Some(base) = game
            .as_ref()
            .filter(|_| !path.as_os_str().is_empty())
            .and_then(|game| game.base_folder(&path))
            .filter(crate::games::BaseFolder::substituted)
        {
            crate::console::record_said(format!(
                "game assets: {} has no {}, so {} is mounted in its place",
                path.display(),
                base.configured,
                base.mounted
            ));
        }
        let roots = game
            .as_ref()
            .map(|game| game.asset_roots(&path, &key.2))
            .unwrap_or_else(|| {
                if path.as_os_str().is_empty() {
                    Vec::new()
                } else {
                    let mut roots = vec![path.clone()];
                    roots.extend(
                        key.2
                            .split(';')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|s| path.join(s)),
                    );
                    roots
                }
            });
        let assets = std::sync::Arc::new(map_model::asset_fs::AssetFileSystem::mount(&roots));
        let palette_name = game
            .as_ref()
            .and_then(|g| g.materials_palette.as_deref())
            .unwrap_or("pics/colormap.pcx");
        let fallback = game.as_ref().and_then(|game| {
            let name = game.materials_palette.as_deref()?;
            [
                game.directory.join(name),
                game.directory.join(Path::new(name).file_name()?),
            ]
            .into_iter()
            .find_map(|path| {
                file_store::read(&path)
                    .ok()
                    .and_then(|bytes| map_model::wal::palette(&bytes, name).ok())
                    .map(std::sync::Arc::new)
            })
        });
        let collection = MaterialCollection::load_assets_with_palette(
            &assets,
            game.as_ref()
                .and_then(|g| g.materials_root.as_deref())
                .unwrap_or("textures"),
            palette_name,
            fallback,
        );
        self.game_asset_warnings = assets
            .warnings()
            .iter()
            .chain(collection.warnings())
            .cloned()
            .collect();
        for warning in &self.game_asset_warnings {
            crate::complain!("game assets: {warning}");
        }
        self.game_materials = collection.into_materials();
        // Quetoo keeps each texture's normal, specular and glow maps beside it; the
        // profile's excludes say which images those are.
        if let Some(game) = &game {
            self.game_materials
                .retain(|material| !game.excludes_material(&material.name));
        }
        self.model_store = crate::entity_models::ModelStore::with_assets(path, assets);
        self.models.clear();
        self.sprites.clear();
        self.models_revision = self.models_revision.wrapping_add(1);
        self.game_asset_key = Some(key);
        true
    }

    /// Adds the textures in a Quake `.wad` to the material collection.
    ///
    /// Loads textures from a `.wad` named by worldspawn's `wad` property. WAD3 contains its
    /// palette; WAD2 requires `palette.lmp` beside the archive or under the game path. WAD2
    /// textures are skipped when no palette is available.
    ///
    /// Returns what had to be skipped.
    pub fn load_wad(&mut self, path: &Path) -> Result<Vec<String>, String> {
        let wad = scene_export::wad::Wad::open(path).map_err(|e| e.to_string())?;
        Ok(self.install_wad(wad))
    }

    // Consume this exact snapshot in priority order, including deferred sources.
    fn install_wad(&mut self, wad: scene_export::wad::Wad) -> Vec<String> {
        self.register_source(MaterialSource::Package(wad.path.clone()));
        let mut remaining = file_store::MATERIAL_ENTRY_LIMIT;
        let scans = self.scan_folders(None, &mut remaining);
        self.rebuild_materials_with(scans, None, Some(wad))
    }

    /// [`Self::load_wad`], and names the package in worldspawn's `wad` property, which is
    /// where the compiler looks for the textures the map uses (`qbsp` reads no others).
    ///
    /// A map that has been saved names it relative to its own folder, which is how both
    /// the compilers and [`Self::wads_named_by_the_map`] resolve it; an unsaved one by its
    /// absolute path. A package the property already names is not named twice. The
    /// property change is one undo step.
    pub fn add_wad_to_map(&mut self, path: &Path) -> Result<Vec<String>, String> {
        if self.in_transaction() {
            return Err("Finish the current drag first.".into());
        }
        let wad = scene_export::wad::Wad::open(path).map_err(|e| e.to_string())?;
        let written = match &self.path {
            Some(map) => relative_material_path(path, map),
            None => absolute_material_path(path)
                .to_string_lossy()
                .replace('\\', "/"),
        };
        let named = self
            .tree
            .world
            .properties
            .iter()
            .find(|(key, _)| key == "wad")
            .map(|(_, value)| value.as_str())
            .unwrap_or_default();
        let mut packages: Vec<&str> = named
            .split(';')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .collect();
        let resolved = resolved_source(path);
        let already = self
            .wads_named_by_the_map()
            .iter()
            .any(|found| resolved_source(found) == resolved);
        if !already {
            if written.contains(';') || written.trim() != written {
                return Err("The package path cannot be stored in the map's wad list.".into());
            }
            packages.push(&written);
            let value = packages.join(";");
            if !self.set_entity_property_on(&[Self::WORLDSPAWN], "wad", &value) {
                return Err("The package could not be added to worldspawn.".into());
            }
        }
        Ok(self.install_wad(wad))
    }

    /// Loads each package worldspawn's `wad` names that is not loaded yet: after the map
    /// opens, and after the property is edited. Returns each package tried, with what it
    /// skipped or why it failed.
    pub fn load_named_wads(&mut self) -> Vec<(PathBuf, Result<Vec<String>, String>)> {
        let mut tried = Vec::new();
        let named = self.wads_named_by_the_map();
        if named.is_empty() {
            return tried;
        }
        let mut loaded: std::collections::HashSet<_> = self
            .material_sources
            .iter()
            .filter_map(|s| match s {
                MaterialSource::Package(path) => Some(resolved_source(path)),
                _ => None,
            })
            .chain(
                self.deferred_materials
                    .iter()
                    .map(|(_, source)| source.path().to_owned()),
            )
            .collect();
        let mut changed = false;
        for wad in named {
            let path = resolved_source(&wad);
            if !loaded.insert(path) {
                continue;
            }
            if !self.allows_material_path(&wad) {
                tried.push((
                    wad,
                    Err("Select this external package in Materials to load it".into()),
                ));
                continue;
            }
            let result = self.read_wad(&wad);
            if result.is_ok() {
                self.material_sources
                    .push(MaterialSource::Package(wad.clone()));
                changed = true;
            }
            tried.push((wad, result));
        }
        // These packages were appended in priority order by read_wad. No
        // folder needs to be rescanned and no archive needs decoding twice.
        if changed {
            self.finish_materials();
        }
        tried
    }

    /// Reads one `.wad` into the collection, without touching the list of sources.
    ///
    /// What both the loader above and the rebuild below do; the difference between them
    /// is the bookkeeping, not the reading.
    fn read_wad(&mut self, path: &Path) -> Result<Vec<String>, String> {
        let wad = scene_export::wad::Wad::open(path).map_err(|e| e.to_string())?;
        Ok(self.insert_wad(wad))
    }

    fn insert_wad(&mut self, wad: scene_export::wad::Wad) -> Vec<String> {
        // A WAD2's palette may be in the game's packages, which are mounted lazily.
        self.sync_game_assets();
        let path = &wad.path;
        let palette = [
            path.with_file_name("palette.lmp"),
            PathBuf::from(crate::preferences::pref(|p| p.game_path.clone())).join("palette.lmp"),
        ]
        .into_iter()
        .find(|candidate| crate::files::is_file(candidate))
        .and_then(|candidate| scene_export::wad::read_palette(&candidate).ok())
        .or_else(|| {
            let store = &self.model_store;
            let bytes = store
                .read("gfx/palette.lmp")
                .or_else(|| store.read("palette.lmp"))?;
            bytes.as_slice().try_into().ok()
        });

        let mut warnings = Vec::new();
        let mut added = 0;
        for entry in wad.entries() {
            let Some(pixels) = wad.pixels(entry, palette.as_ref()) else {
                warnings.push(format!("{}: no palette to colour it with", entry.name));
                continue;
            };
            self.materials
                .insert(map_model::material::Material::archive_rgba(
                    entry.name.clone(),
                    path.to_path_buf(),
                    entry.width,
                    entry.height,
                    pixels,
                ));
            added += 1;
        }

        if added == 0 && warnings.is_empty() {
            warnings.push(format!("{} holds no textures", path.display()));
        }
        warnings
    }

    /// The `.wad` files worldspawn names, as paths to try.
    ///
    /// `Model::WorldNode`'s `wad` property, which is a `;` separated list. A name is
    /// looked for as it is written, under the game path, and by its own file name in both
    /// -- which is what makes a map written on someone else's machine open here.
    pub fn wads_named_by_the_map(&self) -> Vec<PathBuf> {
        let Some(named) = self
            .tree
            .world
            .properties
            .iter()
            .find(|(key, _)| key == "wad")
            .map(|(_, value)| value.as_str())
        else {
            return Vec::new();
        };
        named
            .split(';')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .filter_map(|name| self.find_named_wad(name))
            .collect()
    }

    /// Where one name in worldspawn's `wad` is on disk, looked for as
    /// [`Self::wads_named_by_the_map`] describes.
    fn find_named_wad(&self, name: &str) -> Option<PathBuf> {
        let game_path = crate::preferences::pref(|p| p.game_path.clone());
        let written = PathBuf::from(name);
        let file_name = written.file_name().map(PathBuf::from);
        // A compiler resolves relative paths against the map first.
        if let Some(map_directory) = self.path.as_ref().and_then(|map| map.parent()) {
            let local = map_directory.join(&written);
            if crate::files::is_file(&local) {
                return Some(local);
            }
        }
        if !written.is_absolute() {
            if let Some(asset) = self.model_store.shared_assets().and_then(|fs| {
                fs.resolve(name).or_else(|| {
                    file_name
                        .as_ref()
                        .and_then(|file| fs.resolve(&file.to_string_lossy()))
                })
            }) {
                if !asset.is_archived() {
                    return Some(asset.origin.clone());
                }
            }
        }
        let candidates = [
            Some(written.clone()),
            (!game_path.is_empty()).then(|| PathBuf::from(&game_path).join(&written)),
            file_name
                .as_ref()
                .map(|name| PathBuf::from(&game_path).join(name))
                .filter(|_| !game_path.is_empty()),
            self.path
                .as_ref()
                .and_then(|map| map.parent())
                .zip(file_name.as_ref())
                .map(|(directory, name)| directory.join(name)),
        ];
        candidates
            .into_iter()
            .flatten()
            .find(|candidate| crate::files::is_file(candidate))
    }

    /// Reads a collection of materials from a directory of images.
    ///
    /// Adds material sources without replacing existing ones. Adding the same folder again moves it
    /// to the end rather than loading it twice. Returns the entries skipped by the loader.
    pub fn load_materials(
        &mut self,
        path: impl AsRef<Path>,
    ) -> Result<Vec<String>, map_model::material::MaterialError> {
        self.load_material_folder(
            path.as_ref(),
            FolderLoad::Explicit,
            file_store::MATERIAL_ENTRY_LIMIT,
        )
    }

    /// Asset textures are defaults; explicit project material sources keep precedence.
    pub fn load_asset_materials(
        &mut self,
        path: &Path,
    ) -> Result<Vec<String>, map_model::material::MaterialError> {
        let current = self.current_material.clone();
        let result =
            self.load_material_folder(path, FolderLoad::Library, file_store::MATERIAL_ENTRY_LIMIT);
        self.current_material = current;
        result
    }

    pub(super) fn load_material_folder(
        &mut self,
        path: &Path,
        mode: FolderLoad,
        mut remaining: usize,
    ) -> Result<Vec<String>, map_model::material::MaterialError> {
        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if mode == FolderLoad::Library
            && self
                .material_sources
                .iter()
                .any(|source| source.path() == resolved)
        {
            return Ok(Vec::new());
        }
        // Reserve the existing folders first. Adding an oversized source must
        // fail before changing the document, not evict already loaded textures.
        let scans = self.scan_folders(Some(&resolved), &mut remaining);
        let prepared = scan_folder(&resolved, &mut remaining)
            .map_err(map_model::material::MaterialError::from)
            .and_then(|(stamp, files)| {
                MaterialCollection::from_scanned_files(&resolved, files)
                    .map(|collection| (stamp, collection))
            });
        let (stamp, collection) = match prepared {
            Ok(loaded) => loaded,
            Err(error) => {
                // During open the defaults are queued, not yet in the collection.
                if mode == FolderLoad::Discovered && !scans.is_empty() {
                    let current = self.current_material.clone();
                    self.rebuild_materials_with(scans, None, None);
                    self.current_material = current;
                }
                return Err(error);
            }
        };
        let warnings = collection.warnings().to_vec();
        let source = MaterialSource::Folder(resolved.clone());
        if mode == FolderLoad::Library {
            self.material_defaults.insert(resolved.clone());
            self.material_sources.insert(0, source);
        } else {
            self.register_source(source);
        }
        // The folder was read just above; reading it again for the rebuild doubled the
        // time a big texture folder took to load.
        self.rebuild_materials_with(scans, Some((resolved, stamp, collection)), None);
        Ok(warnings)
    }

    /// What the materials have been loaded from, in the order they were loaded.
    pub fn material_sources(&self) -> &[MaterialSource] {
        &self.material_sources
    }

    /// Takes one source away and loads what is left again.
    ///
    /// `MaterialCollectionEditor`'s remove: a collection cannot have a folder unpicked
    /// out of it, so what is left is loaded afresh.
    pub fn remove_material_source(&mut self, at: usize) -> bool {
        if at >= self.material_sources.len() {
            return false;
        }
        self.unregister_source(at);
        self.rebuild_materials();
        true
    }

    /// [`Self::remove_material_source`], and for a `.wad`, takes it out of worldspawn's
    /// `wad` property too, so the compiler stops loading it: the other half of
    /// [`Self::add_wad_to_map`]. Every name in the property that leads to the same file
    /// goes; the property goes when it names nothing else. That change is one undo step.
    pub fn remove_material_source_from_map(&mut self, at: usize) -> bool {
        let package = match self.material_sources.get(at) {
            Some(MaterialSource::Package(path)) => Some(path.clone()),
            Some(MaterialSource::Folder(_)) => None,
            None => return false,
        };
        let named = self
            .tree
            .world
            .properties
            .iter()
            .find(|(key, _)| key == "wad")
            .map(|(_, value)| value.as_str());
        // Resolved before the source goes, while the package is still mounted the way it
        // was found.
        let kept = package.zip(named).map(|(package, named)| {
            let package = resolved_source(&package);
            let names: Vec<&str> = named
                .split(';')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .collect();
            let kept: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| {
                    self.find_named_wad(name)
                        .is_none_or(|found| resolved_source(&found) != package)
                })
                .collect();
            (kept.len() != names.len()).then(|| kept.join(";"))
        });
        if let Some(value) = kept.flatten() {
            if self.in_transaction() {
                return false;
            }
            let changed = if value.is_empty() {
                self.remove_entity_property_on(&[Self::WORLDSPAWN], "wad")
            } else {
                self.set_entity_property_on(&[Self::WORLDSPAWN], "wad", &value)
            };
            if !changed {
                return false;
            }
        }
        self.remove_material_source(at)
    }

    /// Loads every source again, in order, into an empty collection.
    ///
    /// Later sources win where two of them hold a material of the same name, which is
    /// what loading them in order means.
    pub(super) fn rebuild_materials(&mut self) {
        self.rebuild_materials_with_limit(file_store::MATERIAL_ENTRY_LIMIT);
    }

    pub(super) fn rebuild_materials_with_limit(&mut self, mut remaining: usize) {
        let scans = self.scan_folders(None, &mut remaining);
        self.rebuild_materials_with(scans, None, None);
    }

    fn scan_folders(&self, except: Option<&Path>, remaining: &mut usize) -> FolderScans {
        let mut scans = HashMap::default();
        for source in &self.material_sources {
            if let MaterialSource::Folder(path) = source {
                if Some(path.as_path()) != except {
                    scans
                        .entry(path.clone())
                        .or_insert_with(|| scan_folder(path, remaining));
                }
            }
        }
        scans
    }

    fn rebuild_materials_with(
        &mut self,
        mut scans: FolderScans,
        mut loaded: Option<(PathBuf, u64, MaterialCollection)>,
        mut opened: Option<scene_export::wad::Wad>,
    ) -> Vec<String> {
        let mut warnings = Vec::new();
        // What was loaded before, by name, for the folders that have not changed to take
        // their materials back from: adding a second folder used to decode the first
        // one's every image again.
        // What this session's decodes learnt about the outgoing collection is kept for
        // the next time those files are read.
        self.save_material_info();
        let mut previous: HashMap<String, map_model::material::Material> =
            std::mem::take(&mut self.materials)
                .into_materials()
                .into_iter()
                .map(|material| (material.name.clone(), material))
                .collect();
        let mut game_inserted = false;
        let mut folders = std::mem::take(&mut self.material_folders);
        for source in self.material_sources.clone() {
            if !game_inserted && !self.material_defaults.contains(source.path()) {
                for material in &self.game_materials {
                    self.materials.insert(material.clone());
                }
                game_inserted = true;
            }
            match source {
                MaterialSource::Folder(path) => {
                    let (stamp, materials) = if let Some((_, stamp, collection)) =
                        loaded.take_if(|(at, ..)| *at == path)
                    {
                        (stamp, collection.into_materials())
                    } else {
                        let Some(scan) = scans.remove(&path) else {
                            crate::complain!("Duplicate material folder: {}", path.display());
                            continue;
                        };
                        let (stamp, files) = match scan {
                            Ok(scan) => scan,
                            Err(error) => {
                                crate::complain!("{}: {error}", path.display());
                                folders.remove(&path);
                                continue;
                            }
                        };
                        if let Some(kept) = folders
                            .get(&path)
                            .filter(|cache| cache.stamp == stamp)
                            .and_then(|cache| cache.take_materials(&mut previous))
                        {
                            for material in kept {
                                self.materials.insert(material);
                            }
                            continue;
                        }
                        let materials = match MaterialCollection::from_scanned_files(&path, files) {
                            Ok(collection) => {
                                for warning in collection.warnings() {
                                    crate::complain!("materials: {warning}");
                                }
                                collection.into_materials()
                            }
                            Err(error) => {
                                crate::complain!("{}: {error}", path.display());
                                folders.remove(&path);
                                continue;
                            }
                        };
                        (stamp, materials)
                    };
                    folders.insert(path, FolderCache::new(stamp, &materials));
                    for material in materials {
                        self.materials.insert(material);
                    }
                }
                MaterialSource::Package(path) => {
                    if let Some(wad) = opened.take_if(|wad| wad.path == path) {
                        warnings = self.insert_wad(wad);
                        continue;
                    }
                    match self.read_wad(&path) {
                        Ok(warnings) => {
                            for warning in warnings {
                                crate::complain!("wad: {warning}");
                            }
                        }
                        Err(error) => crate::complain!("{}: {error}", path.display()),
                    }
                }
            }
        }

        if !game_inserted {
            for material in &self.game_materials {
                self.materials.insert(material.clone());
            }
        }
        drop(previous);
        folders.retain(|path, _| {
            self.material_sources
                .iter()
                .any(|source| matches!(source, MaterialSource::Folder(at) if at == path))
        });
        self.material_folders = folders;
        self.finish_materials();
        warnings
    }

    fn finish_materials(&mut self) {
        // Put model skins back after replacing or extending the collection.
        self.load_entity_models();

        self.materials_revision = self.materials_revision.wrapping_add(1);
        // A map drawn before the materials were loaded keeps the placeholder; once there
        // is a collection, the first material in it is a better default.
        if self.materials.get(&self.current_material).is_none() {
            if let Some(first) = self.materials.materials().first() {
                self.current_material = first.name.clone();
            } else {
                self.current_material = map_model::shapes::DEFAULT_MATERIAL.to_string();
            }
        }
        add_special_materials(&mut self.materials);
        // Alpha classes and average colours from earlier sessions' decodes, so the
        // renderer's placeholders and passes are right before anything is decoded.
        let waits = |m: &map_model::material::Material| m.is_lazy() && m.info().is_none();
        if self.materials.materials().iter().any(waits) {
            if let Some(file) = material_info_file() {
                map_model::material::InfoCache::load(&file).apply(self.materials.materials());
            }
        }
        self.resolve_brush_primitive_uv();
        self.mark_changed();
    }

    /// Writes what decodes have found out about the lazily read materials (alpha class,
    /// average colour) to the cache in the configuration directory. Called when the
    /// collection is replaced, and by a frontend when it closes.
    pub fn save_material_info(&self) {
        let Some(file) = material_info_file() else {
            return;
        };
        if !self
            .materials
            .materials()
            .iter()
            .any(|m| m.is_lazy() && m.info().is_some())
        {
            return;
        }
        let mut cache = map_model::material::InfoCache::load(&file);
        cache.record(self.materials.materials());
        let _ = cache.save(&file);
    }

    /// Turns any `brushDef` / `brushDef3` face's pending texture matrix into real UV axes,
    /// now that the material sizes are known. A no-op for a map that has none, which is
    /// almost all of them; a face whose material is still missing keeps its matrix for the
    /// next time a collection loads.
    fn resolve_brush_primitive_uv(&mut self) {
        let materials = &self.materials;
        node::map_brushes(&mut self.tree.world, |brush| {
            brush.resolved_primitive_uv(|name| {
                materials
                    .get(name)
                    .map(|material| Vec2f::new(material.width as f32, material.height as f32))
            })
        });
    }

    /// Returns the materials a face may wear.
    pub fn materials(&self) -> &MaterialCollection {
        &self.materials
    }

    /// Returns a counter that changes whenever the collection is replaced.
    pub fn materials_revision(&self) -> u64 {
        self.materials_revision
    }

    /// Returns which material a newly drawn brush gets.
    ///
    /// `Map::currentMaterialName`.
    pub fn current_material(&self) -> &str {
        &self.current_material
    }

    /// Sets which material a newly drawn brush gets.
    pub fn set_current_material(&mut self, name: impl Into<String>) {
        self.current_material = name.into();
    }

    /// Puts the current material on every selected face, or on every face of every
    /// selected brush.
    ///
    /// Replaces any solid/gradient paint so the assigned texture is visible; UVs stay intact.
    /// Returns the number of changed faces. An explicit face selection takes precedence over a
    /// brush selection.
    pub fn apply_current_material(&mut self) -> usize {
        let mut faces = self.selected_edit_faces();
        if faces.is_empty() {
            for (id, brush) in node::brushes_with_ids(&self.tree.world) {
                if self.selection.contains(&id) {
                    faces.extend(
                        (0..brush.geometry().face_count()).map(|face| FaceRef { node: id, face }),
                    );
                }
            }
        }
        self.apply_current_material_on(&faces)
    }

    /// Assign the current material to face-tool handles without expanding to their brush.
    pub fn apply_current_material_on(&mut self, faces: &[FaceRef]) -> usize {
        let name = MaterialName::from(self.current_material.as_str());
        self.edit_faces_on(faces, |face| {
            if face.material_name == name && face.color.is_none() {
                return false;
            }
            face.material_name = name.clone();
            face.set_paint(None);
            true
        })
    }

    /// Gives the faces these surface flags, value and colour, or takes theirs away with
    /// `None`, so they fall back to their texture's. One undo step; returns how many
    /// faces changed.
    pub fn set_surface_attributes_on(
        &mut self,
        faces: &[FaceRef],
        surface: Option<map_model::uv::SurfaceAttributes>,
    ) -> usize {
        self.edit_faces_on(faces, |face| {
            if face.surface_attributes == surface {
                return false;
            }
            face.surface_attributes = surface;
            true
        })
    }

    /// Puts a material on one face, wherever the pointer is, without selecting it first.
    ///
    /// Assigns the material name without changing UV mapping. The operation is one undo step and
    /// returns whether any face changed.
    pub fn begin_material_stroke(&self) -> super::MaterialStroke {
        super::MaterialStroke {
            material: self.current_material.as_str().into(),
            visited: Default::default(),
            mark: self.history.mark(),
            revision: self.local_revision(),
        }
    }

    /// Paint only newly crossed faces, coalescing this gesture without older edits.
    pub fn paint_material_stroke(
        &mut self,
        faces: &[FaceRef],
        stroke: &mut super::MaterialStroke,
    ) -> usize {
        // An edit or an undo here ends the stroke. What other participants select or
        // change meanwhile does not.
        if self.local_revision() != stroke.revision {
            return 0;
        }
        let targets: Vec<_> = faces
            .iter()
            .copied()
            .filter(|face| stroke.visited.insert(*face))
            .collect();
        let changed = self.grouped_since(stroke.mark, |doc| {
            doc.edit_faces_on(&targets, |face| {
                if face.material_name == stroke.material && face.color.is_none() {
                    return false;
                }
                face.material_name = stroke.material.clone();
                face.set_paint(None);
                true
            })
        });
        if changed > 0 {
            stroke.revision = self.local_revision();
        }
        changed
    }

    pub fn paint_face(&mut self, target: FaceRef, material: &str) -> bool {
        self.paint_faces(target.node, std::iter::once(target.face), material)
    }

    /// Puts a material on every face of a brush. The paint tool's double click.
    pub fn paint_brush(&mut self, node: NodeId, material: &str) -> bool {
        let Some(brush) = self.brush(node) else {
            return false;
        };
        self.paint_faces(node, 0..brush.geometry().face_count(), material)
    }

    /// Shared body of [`Self::paint_face`] and [`Self::paint_brush`]: sets the material
    /// on the given geometry faces of one brush and records it as a single edit.
    fn paint_faces(
        &mut self,
        node: NodeId,
        geometry_faces: impl Iterator<Item = usize>,
        material: &str,
    ) -> bool {
        if !self.is_editable(node) {
            return false;
        }
        let Some(brush) = self.brush(node) else {
            return false;
        };
        let mut changed = None;
        for index in geometry_faces.filter_map(|index| brush.source_face_index(index)) {
            let face = &brush.faces()[index];
            if face.material_name != material || face.color.is_some() {
                let (faces, name) = changed
                    .get_or_insert_with(|| (brush.faces().to_vec(), MaterialName::from(material)));
                faces[index].material_name = name.clone();
                faces[index].set_paint(None);
            }
        }
        let Some((faces, _)) = changed else {
            return false;
        };
        let Ok(edited) = brush.with_updated_faces(&self.world_bounds, faces) else {
            return false;
        };
        self.apply_and_record(Edit::Changed {
            before: vec![brush_node(node, brush.clone())],
            after: vec![brush_node(node, edited)],
        })
    }

    /// Every material name worn by a face somewhere in the map, sorted, without repeats.
    ///
    /// `ReplaceMaterialDialog` fills its "replace" list from the whole collection and its
    /// "with" list from the same; this is for showing which of them are actually in use,
    /// so replacing one that is not there is not offered.
    pub fn materials_in_use(&self) -> Vec<String> {
        let mut names = std::collections::BTreeSet::new();
        // Adjacent faces often share a name, especially on uniformly painted brushes.
        let mut previous = None;
        node::visit_brushes(&self.tree.world, |_, brush, _| {
            for face in brush.faces() {
                let name = face.material_name.as_str();
                if previous != Some(name) {
                    names.insert(name);
                    previous = Some(name);
                }
            }
        });
        names.into_iter().map(str::to_owned).collect()
    }

    /// Whether a face is in reach of [`Self::replace_material`]: any face when nothing is
    /// selected, otherwise a face of a selected brush or a face that is selected itself.
    fn face_in_replace_scope(&self, scoped: bool, face: FaceRef) -> bool {
        !scoped || self.selection.contains(&face.node) || self.is_face_selected(face)
    }

    /// How many faces [`Self::replace_material`] would change, for the dialog's preview.
    pub fn replaceable_face_count(&self, from: &str) -> usize {
        let scoped = !self.selection.is_empty() || !self.face_selection.is_empty();
        let mut count = 0;
        let open = self.open_group_contents();
        node::visit_brushes(&self.tree.world, |id, brush, layer| {
            if !self.is_editable_on(id, layer, &open) {
                return;
            }
            for index in 0..brush.geometry().face_count() {
                let face = FaceRef {
                    node: id,
                    face: index,
                };
                if !self.face_in_replace_scope(scoped, face) {
                    continue;
                }
                if let Some(source) = brush.source_face_index(index) {
                    if brush.faces()[source].material_name == from {
                        count += 1;
                    }
                }
            }
        });
        count
    }

    /// Swaps one material for another across the map, or across the selection when there
    /// is one.
    ///
    /// `ReplaceMaterialDialog` / `Map::replaceMaterial`: every face wearing `from` is
    /// given `to`, the mapping left where it is. One undo step for the lot. Returns how
    /// many faces changed. When brushes or faces are selected only those are touched, so
    /// the dialog can be pointed at one room; with nothing selected it is the whole map,
    /// which is the common case of retiring a material.
    pub fn replace_material(&mut self, from: &str, to: &str) -> usize {
        if from == to {
            return 0;
        }
        let scoped = !self.selection.is_empty() || !self.face_selection.is_empty();

        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut changed = 0;

        let open = self.open_group_contents();
        let name = MaterialName::from(to);
        node::visit_brushes(&self.tree.world, |id, brush, layer| {
            if !self.is_editable_on(id, layer, &open) {
                return;
            }
            let mut faces = None;
            let mut here = 0;
            for index in 0..brush.geometry().face_count() {
                if !self.face_in_replace_scope(
                    scoped,
                    FaceRef {
                        node: id,
                        face: index,
                    },
                ) {
                    continue;
                }
                let Some(source) = brush.source_face_index(index) else {
                    continue;
                };
                if brush.faces()[source].material_name == from {
                    faces.get_or_insert_with(|| brush.faces().to_vec())[source].material_name =
                        name.clone();
                    here += 1;
                }
            }
            let Some(faces) = faces else {
                return;
            };

            let Ok(edited) = brush.with_updated_faces(&self.world_bounds, faces) else {
                return;
            };
            changed += here;
            before.push(brush_node(id, brush.clone()));
            after.push(brush_node(id, edited));
        });
        if !before.is_empty() && !self.apply_and_record(Edit::Changed { before, after }) {
            return 0;
        }
        changed
    }

    /// Fits one copy of the material onto every face of every selected brush.
    ///
    /// Each face is fitted to the polygon it actually covers, which the geometry knows,
    /// so this is written as its own loop rather than going through
    /// `Document::edit_selected_faces`.
    pub fn fit_materials_to_selection(&mut self, material_size: geometry_math::vec::Vec2f) {
        if self.selection.is_empty() || !material_size.v.iter().all(|v| v.is_finite() && *v > 0.) {
            return;
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        let open = self.open_group_contents();
        node::visit_brushes(&self.tree.world, |id, brush, layer| {
            if !self.selection.contains(&id) || !self.is_editable_on(id, layer, &open) {
                return;
            }
            // Geometry need not include all of the source planes or use their order.
            let mut faces = brush.faces().to_vec();
            brush.for_each_geometry_face(|index, _, polygon| {
                if let Some(source) = brush.source_face_index(index) {
                    faces[source].fit_uv_to_face(polygon, material_size);
                }
            });
            if faces.as_slice() == brush.faces() {
                return;
            }
            let Ok(fitted) = brush.with_updated_faces(&self.world_bounds, faces) else {
                return;
            };
            before.push(brush_node(id, brush.clone()));
            after.push(brush_node(id, fitted));
        });

        if !before.is_empty() {
            self.apply_and_record(Edit::Changed { before, after });
        }
    }
}

const MATERIAL_PATHS: &str = "// heron material-sources ";

fn resolved_source(path: &Path) -> PathBuf {
    path.canonicalize()
        .unwrap_or_else(|_| absolute_material_path(path))
}

fn absolute_material_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut clean = PathBuf::new();
    for part in absolute.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part.as_os_str()),
        }
    }
    clean
}

/// `path` as seen from the folder holding `map`, with `/` separators, or the whole
/// path when the two share no root at all.
pub(crate) fn relative_material_path(path: &Path, map: &Path) -> String {
    // Both sides resolved through symlinks, as material sources are when they load: on
    // macOS `/var` and `/tmp` are links into `/private`, and comparing a resolved source
    // with an unresolved map folder left no shared prefix and an absolute path.
    let path = resolved_source(path);
    let base = resolved_source(map.parent().unwrap_or(Path::new(".")));
    let a: Vec<_> = path.components().collect();
    let b: Vec<_> = base.components().collect();
    let shared = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if shared == 0 {
        return path.to_string_lossy().replace('\\', "/");
    }
    let mut relative = PathBuf::new();
    for _ in shared..b.len() {
        relative.push("..");
    }
    for part in &a[shared..] {
        relative.push(part.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    relative.to_string_lossy().replace('\\', "/")
}

impl Document {
    /// Persist editor resource references as a comment, without changing engine entities.
    pub(super) fn saved_material_paths(&self, map: &Path) -> String {
        let mut active = self
            .material_sources
            .iter()
            .filter(|s| !self.material_defaults.contains(s.path()));
        let mut deferred = self.deferred_materials.iter().peekable();
        let mut index = 0;
        let paths: Vec<_> = std::iter::from_fn(|| {
            if deferred.peek().is_some_and(|(at, _)| *at == index) {
                return deferred.next().map(|(_, source)| source);
            }
            index += 1;
            active.next()
        })
        .map(|source| {
            (
                match source {
                    MaterialSource::Folder(_) => "folder",
                    MaterialSource::Package(_) => "wad",
                },
                relative_material_path(source.path(), map),
            )
        })
        .collect();
        format!(
            "{MATERIAL_PATHS}{}\n",
            serde_json::to_string(&paths).expect("string resource paths serialize")
        )
    }

    pub fn project_material_folder(&self) -> Option<PathBuf> {
        self.material_sources
            .iter()
            .rev()
            .find_map(|source| match source {
                MaterialSource::Folder(path) if !self.material_defaults.contains(path) => {
                    Some(path.clone())
                }
                _ => None,
            })
    }

    /// Only call after a successful explicit selection in the file chooser.
    pub fn remember_material_source(&self, path: &Path) {
        let Ok(path) = path.canonicalize() else {
            return;
        };
        crate::preferences::edit(|p| {
            let mut list: std::collections::BTreeSet<PathBuf> =
                serde_json::from_str(&p.approved_materials).unwrap_or_default();
            if list.insert(path) {
                if let Ok(value) = serde_json::to_string(&list) {
                    p.approved_materials = value;
                }
            }
        });
    }

    fn unregister_source(&mut self, at: usize) {
        let removed = self.material_sources.remove(at);
        if self.material_defaults.remove(removed.path()) {
            return;
        }
        let index = at - self.material_defaults.len();
        for (before, _) in &mut self.deferred_materials {
            if *before > index {
                *before -= 1;
            }
        }
    }

    /// Enabling a deferred source restores its original priority. Explicitly
    /// re-adding an already active source still moves it to the end.
    fn register_source(&mut self, source: MaterialSource) {
        let path = match &source {
            MaterialSource::Package(path) => resolved_source(path),
            MaterialSource::Folder(path) => path.clone(),
        };
        if let Some(at) = self.material_sources.iter().position(|s| {
            s.path() == path
                || matches!(s, MaterialSource::Package(p) if resolved_source(p) == path)
        }) {
            self.unregister_source(at);
        }
        // Restored references already hold canonical paths when they exist.
        if let Some(slot) = self
            .deferred_materials
            .iter()
            .position(|(_, s)| s.path() == path)
        {
            let (index, _) = self.deferred_materials.remove(slot);
            for (before, _) in &mut self.deferred_materials[slot..] {
                *before += 1;
            }
            self.material_sources
                .insert(self.material_defaults.len() + index, source);
        } else {
            self.material_sources.push(source);
        }
    }

    pub(crate) fn allows_material_path(&self, path: &Path) -> bool {
        if cfg!(target_arch = "wasm32") {
            return true;
        }
        let Ok(actual) = path.canonicalize() else {
            return false;
        };
        if let Some(parent) = self.path.as_deref().and_then(Path::parent) {
            let parent = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            let root = parent
                .ancestors()
                .find(|p| {
                    p.file_name()
                        .is_some_and(|s| s.eq_ignore_ascii_case("maps"))
                })
                .and_then(Path::parent)
                .filter(|p| p.parent().is_some())
                .unwrap_or(parent);
            if root.canonicalize().is_ok_and(|r| actual.starts_with(r)) {
                return true;
            }
            // Save As can put the map beside maps/ in another project subfolder.
            // Only admit the real shared textures/ subtree, never a symlink out.
            if let Some(project) = parent
                .canonicalize()
                .ok()
                .and_then(|p| p.parent().map(Path::to_owned))
            {
                if project.join("maps").is_dir() && actual.starts_with(project.join("textures")) {
                    return true;
                }
            }
        }
        crate::preferences::pref(|p| {
            let approved: Vec<PathBuf> =
                serde_json::from_str(&p.approved_materials).unwrap_or_default();
            approved.contains(&actual)
                || (!p.game_path.is_empty()
                    && Path::new(&p.game_path)
                        .canonicalize()
                        .is_ok_and(|game| actual.starts_with(game)))
        })
    }

    /// On open, submit library and project folders together to the same scan.
    /// A recovery copy has its own explicit paths and must not discover siblings.
    pub(super) fn restore_materials(
        &mut self,
        source: &str,
        map: &Path,
        discover: bool,
    ) -> Result<(), map_model::material::MaterialError> {
        for folder in crate::assets::folders() {
            let path = folder.join("textures");
            if crate::files::is_dir(&path) {
                let path = path.canonicalize().unwrap_or(path);
                if self.material_defaults.insert(path.clone()) {
                    self.material_sources
                        .insert(0, MaterialSource::Folder(path));
                }
            }
        }
        let explicit = self.restore_material_paths(source, map);
        if !explicit && discover {
            if let Some(path) = crate::document_setup::project_material_directory(map)
                .filter(|p| self.allows_material_path(p))
            {
                for warning in self.load_material_folder(
                    &path,
                    FolderLoad::Discovered,
                    file_store::MATERIAL_ENTRY_LIMIT,
                )? {
                    crate::complain!("materials: {warning}");
                }
                return Ok(());
            }
        }
        if !self.material_sources.is_empty() {
            let current = self.current_material.clone();
            self.rebuild_materials();
            if self.material_sources.len() == self.material_defaults.len() {
                self.current_material = current;
            }
        }
        Ok(())
    }

    fn restore_material_paths(&mut self, source: &str, map: &Path) -> bool {
        let Some(line) = source
            .lines()
            .find_map(|line| line.strip_prefix(MATERIAL_PATHS))
        else {
            return false;
        };
        let paths = match serde_json::from_str::<Vec<(String, String)>>(line) {
            Ok(paths) => paths,
            Err(error) => {
                crate::complain!("material paths: {error}");
                return false;
            }
        };
        let mut seen = std::collections::HashSet::new();
        // Keep the last occurrence, just as loading a directory again moves it last.
        let mut sources = Vec::new();
        let mut active_count = 0;
        for (kind, name) in paths.into_iter().rev() {
            let raw = absolute_material_path(&map.parent().unwrap_or(Path::new(".")).join(name));
            let folder = match kind.as_str() {
                "folder" => true,
                "wad" => false,
                _ => {
                    crate::complain!("unknown material source: {kind}");
                    continue;
                }
            };
            let path = raw.canonicalize().unwrap_or(raw);
            if !seen.insert(path.clone()) {
                continue;
            }
            let active = active_count < 64 && self.allows_material_path(&path);
            if active {
                active_count += 1;
            } else {
                crate::complain!(
                    "Skipped material source {}. Select it in Materials to load it.",
                    path.display()
                );
            }
            let source = if folder {
                MaterialSource::Folder(path)
            } else {
                MaterialSource::Package(path)
            };
            sources.push((source, active));
        }
        let mut before = 0;
        for (source, active) in sources.into_iter().rev() {
            if active {
                if self.material_defaults.remove(source.path()) {
                    self.material_sources.retain(|s| s.path() != source.path());
                }
                self.material_sources.push(source);
                before += 1;
            } else {
                self.deferred_materials.push((before, source));
            }
        }
        true
    }
}

type FolderScans = HashMap<PathBuf, std::io::Result<(u64, Vec<PathBuf>)>>;

/// Hash and load exactly the same inventory, without walking a folder twice.
fn scan_folder(folder: &Path, remaining: &mut usize) -> std::io::Result<(u64, Vec<PathBuf>)> {
    let mut files = file_store::walk_materials(folder, remaining)?;
    files.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for path in &files {
        path.hash(&mut h);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let meta = path.symlink_metadata()?;
            if !meta.is_file() {
                return Err(std::io::Error::other("Texture library changed during scan"));
            }
            meta.len().hash(&mut h);
            meta.modified().ok().hash(&mut h);
        }
    }
    Ok((h.finish(), files))
}

/// A later source may have overridden a name even if its file is under
/// the same root. Check the original file paths in order before reusing pixels.
pub(super) struct FolderCache {
    stamp: u64,
    names: Vec<String>,
    paths_hash: u64,
}

impl FolderCache {
    fn new(stamp: u64, materials: &[Material]) -> Self {
        let mut paths = std::collections::hash_map::DefaultHasher::new();
        let mut names = Vec::with_capacity(materials.len());
        for material in materials {
            names.push(material.name.clone());
            material.path.hash(&mut paths);
        }
        Self {
            stamp,
            names,
            paths_hash: paths.finish(),
        }
    }

    fn take_materials(&self, previous: &mut HashMap<String, Material>) -> Option<Vec<Material>> {
        let mut paths = std::collections::hash_map::DefaultHasher::new();
        for name in &self.names {
            previous.get(name)?.path.hash(&mut paths);
        }
        if paths.finish() != self.paths_hash {
            return None;
        }
        self.names
            .iter()
            .map(|name| previous.remove(name))
            .collect()
    }
}
