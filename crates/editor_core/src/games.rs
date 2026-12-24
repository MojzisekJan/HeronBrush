//! The games the editor knows about, and what each one brings with it.
//!
//! A game directory contains `GameConfig.cfg`, which names map formats, entity definitions,
//! material paths and tool materials. Configurations are discovered in the `games` folder of the
//! profile directory, in `games` beside the application, and (when running from a checkout)
//! in the repository's `gamedata`.
//!
//! [`scene_export::gameconfig`] reads game configurations as JSON with comments and optional trailing
//! commas.
//!
//! What a game is *for* here is opening a map: it says which format to write, which FGD to
//! load, and where the materials are, none of which the editor could otherwise know. The
//! game path -- the directory holding the actual assets -- is the user's, since a config
//! shipped with a game says nothing about where that user keeps it.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::preferences;

/// A game the editor can open a map for.
#[derive(Debug, Clone)]
pub struct Game {
    /// What the config calls it.
    pub name: String,
    /// The directory the config was read from, which is where its FGDs live.
    pub directory: PathBuf,
    /// Icon named by the configuration, relative to its directory.
    pub icon: Option<PathBuf>,
    /// Base-game directory below the installation root.
    pub search_path: Option<String>,
    /// Folders to mount in place of `search_path` when the game path has none of that
    /// name: `heron.searchPathAlternatives`, OpenArena's `baseoa` for Quake 3.
    pub search_path_alternatives: Vec<String>,
    /// The map formats it accepts, in the order the config lists them; the first is what
    /// a new map is written in, and each may name a map to start from.
    pub formats: Vec<Format>,
    /// The entity definitions to load, as paths under the config's own directory.
    pub definitions: Vec<PathBuf>,
    /// Where its materials live, under the game path.
    pub materials_root: Option<String>,
    /// Globs naming images under the root that are not materials, but another one's
    /// normal, specular or glow map.
    pub materials_excludes: Vec<String>,
    /// Game-relative indexed texture palette.
    pub materials_palette: Option<String>,
    /// The worldspawn key naming the map's texture packages (`wad`), when the game keeps
    /// its materials in packages the map has to name for the compiler.
    pub materials_attribute: Option<String>,
    /// The material a clip brush wears, when the config names one.
    pub clip_material: Option<String>,
    /// The material a skipped face wears, when the config names one.
    pub skip_material: Option<String>,
    /// The tags the configuration gives brushes, in the order it lists them.
    pub brush_tags: Vec<Tag>,
    /// The tags it gives brush faces.
    pub face_tags: Vec<Tag>,
    /// `faceattribs.surfaceflags` names, in bit order -- entry `i` names the bit `1 << i`,
    /// an unused slot an empty string. What `FaceAttribsEditor` labels its ticks with.
    pub surface_flag_names: Vec<String>,
    /// `faceattribs.contentflags` names, in bit order.
    pub content_flag_names: Vec<String>,
    /// Whether a map exported for the game's compiler has its groups and layers merged
    /// into the worldspawn, because the compiler drops what is in a `func_group`.
    pub merge_groups_on_export: bool,
    /// `faceattribs.defaults.scale`, the UV scale new faces get.
    pub default_uv_scale: Option<(f32, f32)>,
    /// Default expression controlling entity preview model scale.
    pub entity_scale: Option<map_model::model_definition::ModelDefinition>,
    /// Whether the entity browser offers Heron's built-in classes beside the profile's
    /// own: `heron.builtinEntities`, or by default only for Heron's own profile and
    /// Generic.
    pub builtin_entities: bool,
    /// `entities.setDefaultProperties`: whether a new entity gets its class's defaults.
    pub set_default_properties: bool,
}

/// A name a configuration gives to the brushes or faces that match a rule.
///
/// Game configuration tags classify brushes by classname, material or surface/content flags. They
/// drive visibility filters and selection actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// What the configuration calls it, which is what the view filter lists.
    pub name: String,
    /// What decides whether it applies.
    pub rule: TagRule,
    /// The glob the rule is tested against.
    pub pattern: String,
    /// Whether the configuration marks it as something drawn through.
    pub transparent: bool,
}

/// What a tag matches on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagRule {
    /// The classname of the entity the brush belongs to.
    Classname,
    /// The material a face wears.
    Material,
    /// A bit of the face's content flags.
    ContentFlag,
    /// A bit of its surface flags.
    SurfaceFlag,
    /// A `surfaceparm` of the shader the face's material came from,
    /// `SurfaceParmTagMatcher`.
    SurfaceParm,
    /// Something this does not test, so the tag never applies.
    Unknown,
}

impl Tag {
    /// Whether a name matches this tag's pattern.
    ///
    /// Material patterns use case-insensitive glob matching.
    pub fn matches_name(&self, name: &str) -> bool {
        text_utils::string_compare::str_matches_glob(
            name,
            &self.pattern,
            text_utils::string_compare::CaseSensitivity::Insensitive,
        )
    }

    /// Whether a flags value carries any bit this tag names -- `FlagsTagMatcher::matches`,
    /// which is an overlap test, not a subset one, so "Liquid" (lava|slime|water) matches
    /// a face that is only water.
    pub fn matches_flags(&self, flags: i32) -> bool {
        self.pattern
            .trim()
            .parse::<i32>()
            .is_ok_and(|mask| mask != 0 && flags & mask != 0)
    }
}

/// The tags one block of a configuration lists.
fn read_tags(tags: &[scene_export::gameconfig::FaceTag]) -> Vec<Tag> {
    tags.iter()
        .map(|tag| Tag {
            name: tag.name.clone(),
            rule: match tag.match_kind.as_str() {
                "classname" => TagRule::Classname,
                "material" | "texture" => TagRule::Material,
                "contentflag" => TagRule::ContentFlag,
                "surfaceflag" => TagRule::SurfaceFlag,
                "surfaceparm" => TagRule::SurfaceParm,
                _ => TagRule::Unknown,
            },
            pattern: tag.pattern.clone(),
            transparent: tag.attribs.iter().any(|attrib| attrib == "transparent"),
        })
        .collect()
}

/// One of the formats a game accepts, and what a new map in it starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format {
    /// The dialect the map is written in.
    pub format: map_model::map_format::MapFormat,
    /// What the configuration calls it, which is what the chooser shows -- a game may
    /// list two spellings of the same dialect, and the name is how they are told apart.
    pub name: String,
    /// A map to open a new document from, under the configuration's own directory.
    ///
    /// The configured `initialmap` is copied into a new document as its starting geometry.
    pub initial_map: Option<PathBuf>,
}

/// The base-game folder a game path is mounted with; see [`Game::base_folder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseFolder {
    /// The profile's `filesystem.searchpath`.
    pub configured: String,
    /// The folder that is mounted: the configured one, or what stands in for it.
    pub mounted: String,
}

impl BaseFolder {
    /// Whether another folder stands in for the configured one.
    pub fn substituted(&self) -> bool {
        self.configured != self.mounted
    }
}

/// The name of the one folder directly in `game_path` that holds game packages, if
/// exactly one does.
fn only_package_folder(game_path: &Path) -> Option<String> {
    const PACKAGES: [&str; 4] = ["pak", "pk3", "pk4", "zip"];
    let holds_packages = |folder: &Path| {
        crate::files::read_dir(folder).is_ok_and(|entries| {
            entries.iter().any(|entry| {
                entry
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        PACKAGES.contains(&extension.to_ascii_lowercase().as_str())
                    })
                    && crate::files::is_file(entry)
            })
        })
    };
    let entries = crate::files::read_dir(game_path).ok()?;
    let mut found = entries
        .iter()
        .filter(|entry| crate::files::is_dir(entry) && holds_packages(entry));
    let only = found.next()?;
    if found.next().is_some() {
        return None;
    }
    only.file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

impl Game {
    /// User-facing name for the bundled general-purpose profile.
    pub fn display_name(&self) -> &str {
        if self.name == "heron_brush" {
            "Heron Brush"
        } else {
            &self.name
        }
    }

    /// Ordered roots: the profile's own `assets` folder, configured base game,
    /// installation root, then mods separated by `;`. Later roots override earlier roots,
    /// including their loose files.
    ///
    /// The profile's folder holds editor-only files the game does not have, such as the
    /// models Neverball's FGD draws its ball start, goal and coins with. TrenchBroom
    /// mounts it the same way, under everything else.
    pub fn asset_roots(&self, game_path: &Path, mods: &str) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        let own = self.directory.join("assets");
        if crate::files::is_dir(&own) {
            roots.push(own);
        }
        if game_path.as_os_str().is_empty() {
            return roots;
        }
        if let Some(base) = self.base_folder(game_path) {
            roots.push(game_path.join(base.mounted));
        }
        roots.push(game_path.to_path_buf());
        for name in mods
            .split(';')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            let path = game_path.join(name);
            roots.retain(|root| root != &path);
            roots.push(path);
        }
        roots
    }

    /// The base-game folder [`Self::asset_roots`] mounts under `game_path`: the profile's
    /// search path, unless the game path has no such folder and does have a stand-in.
    ///
    /// OpenArena is played with the Quake 3 profile but keeps its data in `baseoa`, not
    /// `baseq3`. The stand-ins are the profile's `heron.searchPathAlternatives`, and then
    /// the one folder in the game path that holds packages (`.pk3`, `.pak` and the like)
    /// when exactly one does. Without either the missing folder is mounted as before,
    /// and the mount warns that it is not there.
    ///
    /// `None` when the profile has no search path of its own (`.`) or the game path is
    /// already that folder or one of its stand-ins.
    pub fn base_folder(&self, game_path: &Path) -> Option<BaseFolder> {
        let base = self
            .search_path
            .as_deref()
            .filter(|base| !base.is_empty() && *base != ".")?;
        // A game path that is the base folder itself, whatever its case, mounts nothing
        // more.
        let names = |folder: &str| {
            game_path.ends_with(folder)
                || game_path
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(folder))
        };
        if names(base)
            || self
                .search_path_alternatives
                .iter()
                .any(|alternative| names(alternative))
        {
            return None;
        }
        // The folder as it is spelled on disk: Heretic II's demo has `Base` for `base`.
        let found = child_ignoring_case(game_path, base);
        let configured = BaseFolder {
            configured: base.to_string(),
            mounted: found.file_name().map_or_else(
                || base.to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
        };
        if crate::files::is_dir(&found) || !crate::files::is_dir(game_path) {
            return Some(configured);
        }
        let stand_in = self
            .search_path_alternatives
            .iter()
            .find(|alternative| crate::files::is_dir(&game_path.join(alternative)))
            .cloned()
            .or_else(|| only_package_folder(game_path));
        Some(match stand_in {
            Some(mounted) => BaseFolder {
                configured: base.to_string(),
                mounted,
            },
            None => configured,
        })
    }

    /// The FGD to load: the first the config names that is actually there.
    pub fn definition_file(&self) -> Option<PathBuf> {
        self.definitions
            .iter()
            .find(|path| crate::files::is_file(path))
            .cloned()
    }

    /// Where this game's materials are, given where the user keeps the game itself.
    pub fn materials_directory(&self, game_path: &Path) -> Option<PathBuf> {
        let root = self.materials_root.as_ref()?;
        let directory = game_path.join(root);
        crate::files::is_dir(&directory).then_some(directory)
    }

    /// Whether the configuration's `excludes` leave the material `name` out of the
    /// collection. The globs are matched against the whole name, ignoring case, as
    /// TrenchBroom does: `*_norm` leaves out `base1/wall_norm`.
    pub fn excludes_material(&self, name: &str) -> bool {
        self.materials_excludes.iter().any(|pattern| {
            text_utils::string_compare::str_matches_glob(
                name,
                pattern,
                text_utils::string_compare::CaseSensitivity::Insensitive,
            )
        })
    }
}

/// `directory/name`, spelt as it is on disk when only the case differs.
///
/// A game made for Windows names its folders in any case: the Heretic II demo installs
/// `Base`, and its profile's search path is `base`. Windows and TrenchBroom find either;
/// a case-sensitive file system needs the spelling that is there.
fn child_ignoring_case(directory: &Path, name: &str) -> PathBuf {
    let exact = directory.join(name);
    if crate::files::is_dir(&exact) {
        return exact;
    }
    crate::files::read_dir(directory)
        .ok()
        .and_then(|children| {
            children.into_iter().find(|child| {
                crate::files::is_dir(child)
                    && child
                        .file_name()
                        .is_some_and(|found| found.eq_ignore_ascii_case(name))
            })
        })
        .unwrap_or(exact)
}

/// The directories a game configuration is looked for in.
///
/// [`user_games_directory`] holds a user's own; `games` beside the executable is where a
/// package puts the ones it ships, and a build run from the checkout reads the
/// repository's `gamedata` instead. All are read, and a user's own wins where the names
/// collide, since that is the one they edited.
fn search_paths() -> Vec<PathBuf> {
    let mut paths = vec![user_games_directory()];
    let beside = crate::preferences::install_directory().map(|dir| dir.join("games"));
    match beside.filter(|dir| crate::files::is_dir(dir)) {
        Some(beside) => paths.push(beside),
        None => paths.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata")),
    }
    paths
}

/// Where a user's own game configurations go: `games` in the profile directory, one
/// folder per game, each holding its `GameConfig.cfg`.
pub fn user_games_directory() -> PathBuf {
    crate::preferences::config_dir().join("games")
}

/// The games that can be offered, in the order the folders are searched. Each is read as it
/// is asked for, and of two with one name the first counts.
fn offered() -> impl Iterator<Item = Rc<Game>> {
    search_paths()
        .into_iter()
        .filter_map(|search| crate::files::read_dir(&search).ok())
        .flatten()
        .map(|entry| entry.join("GameConfig.cfg"))
        .filter(|config| crate::files::is_file(config))
        .filter_map(read_unless_known)
        // Heron Brush is our general-purpose profile; do not offer the upstream duplicate.
        .filter(|game| game.name != "Generic")
}

/// [`read`], but a configuration read before is read again only once its file has changed.
fn read_unless_known(config: PathBuf) -> Option<Rc<Game>> {
    type Stamp = (u64, std::time::SystemTime);
    type Known = std::collections::HashMap<PathBuf, (Stamp, Rc<Game>)>;
    thread_local! {
        static KNOWN: std::cell::RefCell<Known> = Default::default();
    }
    // Where files have no such record, as in a browser, nothing is remembered.
    let stamp = std::fs::metadata(&config)
        .ok()
        .and_then(|meta| Some((meta.len(), meta.modified().ok()?)));
    KNOWN.with_borrow_mut(|known| {
        if let (Some(stamp), Some((read_at, game))) = (stamp, known.get(&config)) {
            if stamp == *read_at {
                return Some(game.clone());
            }
        }
        let game = Rc::new(read(&config).ok()?);
        if let Some(stamp) = stamp {
            known.insert(config, (stamp, game.clone()));
        }
        Some(game)
    })
}

/// Every game found, sorted by name.
///
/// A config that cannot be read is left out rather than reported: the list is what the
/// editor can offer, and a broken config offers nothing. `read` gives the error when one
/// game is asked for by name.
pub fn all() -> Vec<Game> {
    let mut found: Vec<Rc<Game>> = Vec::new();
    for game in offered() {
        if !found.iter().any(|already| already.name == game.name) {
            found.push(game);
        }
    }
    found.sort_by(|one, other| {
        (one.name != "heron_brush")
            .cmp(&(other.name != "heron_brush"))
            .then_with(|| one.display_name().cmp(other.display_name()))
    });
    found.iter().map(|game| Game::clone(game)).collect()
}

/// Reads one game configuration.
pub fn read(config: &Path) -> Result<Game, scene_export::gameconfig::GameConfigError> {
    let read = scene_export::gameconfig::parse_file(config)?;
    let directory = config
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    Ok(Game {
        name: if read.name.is_empty() {
            directory
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "game".to_string())
        } else {
            read.name.clone()
        },
        search_path: read.search_path.clone(),
        search_path_alternatives: read.search_path_alternatives.clone(),
        icon: read.icon.as_ref().map(|name| directory.join(name)),
        formats: read_formats(&directory, &read.file_formats),
        definitions: read
            .definitions
            .iter()
            .map(|name| directory.join(name))
            .collect(),
        materials_root: read.materials_root.clone(),
        materials_excludes: read.materials_excludes.clone(),
        materials_palette: read.materials_palette.clone(),
        materials_attribute: read.materials_attribute.clone(),
        clip_material: read.tool_texture("clip"),
        skip_material: read.tool_texture("skip"),
        brush_tags: read_tags(&read.brush_tags),
        face_tags: read_tags(&read.face_tags),
        surface_flag_names: read.surface_flags.clone(),
        content_flag_names: read.content_flags.clone(),
        merge_groups_on_export: read.merge_groups_on_export,
        entity_scale: read
            .entity_scale_expression
            .as_deref()
            .and_then(|s| map_model::model_definition::parse_model_definition(s).ok()),
        default_uv_scale: read.default_uv_scale.map(|(u, v)| (u as f32, v as f32)),
        builtin_entities: read
            .builtin_entities
            .unwrap_or(read.name == "heron_brush" || read.name == "Generic"),
        set_default_properties: read.set_default_properties,
        directory,
    })
}

/// The map formats a config lists, in order, with whatever each starts a new map from.
///
/// Keep the Valve default when no supported format is listed.
fn read_formats(directory: &Path, entries: &[(String, Option<String>)]) -> Vec<Format> {
    let mut formats: Vec<Format> = Vec::new();
    for (name, initial) in entries {
        let name = name.as_str();
        let format = match name {
            spelling if spelling.eq_ignore_ascii_case("Standard") => {
                map_model::map_format::MapFormat::Standard
            }
            spelling if spelling.eq_ignore_ascii_case("Hexen2") => {
                map_model::map_format::MapFormat::Hexen2
            }
            // Every other spelling a game uses -- "Valve", "Quake2 (Valve)", "Quake3
            // (Valve)" -- writes the Valve dialect's face lines, which is the part of the
            // format this editor decides. What the surface attributes carry comes from
            // the map itself.
            spelling if spelling.to_ascii_lowercase().contains("valve") => {
                map_model::map_format::MapFormat::Valve
            }
            // Quake 2's face lines, flags and all, which Daikatana's share.
            spelling
                if ["Quake2", "Daikatana"]
                    .iter()
                    .any(|known| spelling.eq_ignore_ascii_case(known)) =>
            {
                map_model::map_format::MapFormat::Quake2
            }
            // The same lines for Quake 3's non-primitive brushes, with the flags on every
            // face. Neverball's mapc reads nothing else, and its profile's initial map is
            // listed under "Quake3".
            spelling
                if ["Quake3", "Quake3 (legacy)"]
                    .iter()
                    .any(|known| spelling.eq_ignore_ascii_case(known)) =>
            {
                map_model::map_format::MapFormat::Quake3
            }
            _ => continue,
        };

        let initial_map = initial.as_ref().map(|name| directory.join(name));
        if !formats.iter().any(|already| already.name == name) {
            formats.push(Format {
                format,
                name: name.to_string(),
                initial_map,
            });
        }
    }

    if formats.is_empty() {
        formats.push(valve_format());
    }
    formats
}

/// The Valve dialect, for a configuration that names no format this editor can write.
fn valve_format() -> Format {
    Format {
        format: map_model::map_format::MapFormat::Valve,
        name: "Valve".to_string(),
        initial_map: None,
    }
}

/// The game the preferences say to start from, if it is still there.
pub fn current() -> Option<Game> {
    let wanted = preferences::pref(|p| p.game.clone());
    if wanted.is_empty() {
        return None;
    }
    offered()
        .find(|game| game.name == wanted)
        .map(|game| Game::clone(&game))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `GameConfig.cfg` in its usual shape, comments and all.
    const CONFIG: &str = r#"
// A game configuration.
{
    "version": 9,
    "name": "example",
    "icon": "badge.png",
    "fileformats": [
        { "format": "Valve", "initialmap": "initial_valve.map" },
        { "format": "Standard" }
    ],
    "materials": { "root": "textures", "extensions": [".png"] },
    "entities": { "definitions": [ "example.fgd" ] },
    "tags": {
        "brush": [],
        "brushface": [
            { "name": "Clip", "match": "material", "pattern": "clip", "attribs": [] },
            { "name": "Skip", "match": "material", "pattern": "skip", "attribs": [] },
            { "name": "Detail", "match": "contentflag", "flags": ["detail"] }
        ]
    },
    "faceattribs": {
        "surfaceflags": [ { "name": "light" }, { "name": "slick" } ],
        "contentflags": [ { "name": "solid" }, { "unused": true }, { "name": "detail" } ]
    }
}
"#;

    fn written(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("heron-games-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("the directory is made");
        let config = directory.join("GameConfig.cfg");
        std::fs::write(&config, CONFIG).expect("the config is written");
        config
    }

    #[test]
    fn the_current_game_is_the_one_the_list_offers() {
        for game in all() {
            preferences::edit(|p| p.game = game.name.clone());
            assert_eq!(current().map(|g| g.directory), Some(game.directory));
        }
        for missing in ["", "Generic", "no such game"] {
            preferences::edit(|p| p.game = missing.to_owned());
            assert!(current().is_none(), "{missing:?}");
        }
    }

    #[test]
    fn a_changed_configuration_is_read_again() {
        let config = written("changed");
        let first = read_unless_known(config.clone()).unwrap();
        let again = read_unless_known(config.clone()).unwrap();
        assert!(Rc::ptr_eq(&first, &again));
        let text = CONFIG.replace("\"example\"", "\"another example\"");
        std::fs::write(&config, text).unwrap();
        let changed = read_unless_known(config.clone()).unwrap();
        assert_eq!(first.name, "example");
        assert_eq!(changed.name, "another example");
        std::fs::remove_file(&config).unwrap();
        assert!(read_unless_known(config).is_none());
    }

    #[test]
    fn every_bundled_profile_and_definition_is_readable() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let expected = [
            ("heron_brush", "heron_brush"),
            ("DDayNormandy", "D-Day Normandy"),
            ("Daikatana", "Daikatana"),
            ("DigitalPaintball2", "Digital Paint: Paintball 2"),
            ("Generic", "Generic"),
            ("Halflife", "Half-Life"),
            ("Heretic2", "Heretic 2"),
            ("Hexen2", "Hexen 2"),
            ("Kingpin", "Kingpin"),
            ("Neverball", "Neverball"),
            ("Quake", "Quake"),
            ("Quake2", "Quake 2"),
            ("Quake3", "Quake 3"),
            ("Quetoo", "Quetoo"),
            ("SoF", "SoF"),
            ("Wrath", "Wrath"),
        ];
        for (folder, name) in expected {
            let game = read(&root.join(folder).join("GameConfig.cfg"))
                .unwrap_or_else(|error| panic!("{folder}: {error}"));
            assert_eq!(game.name, name);
            assert!(
                game.icon.as_ref().is_some_and(|path| path.is_file()),
                "{folder} icon"
            );
            assert!(!game.formats.is_empty(), "{folder}");
            // Only Neverball's mapc drops the brushes of a func_group.
            assert_eq!(
                game.merge_groups_on_export,
                folder == "Neverball",
                "{folder}"
            );
            assert!(game.definition_file().is_some(), "{folder}");
            // Heron's built-in classes are offered only where the game knows them.
            assert_eq!(
                game.builtin_entities,
                folder == "heron_brush" || folder == "Generic",
                "{folder}"
            );
            for path in &game.definitions {
                let source = std::fs::read_to_string(path).unwrap();
                let definitions = match path.extension().and_then(|ext| ext.to_str()) {
                    Some("def") => map_model::def::read_def(&source).unwrap(),
                    Some("ent") => map_model::ent::read_ent(&source).unwrap(),
                    _ => map_model::fgd::read_fgd_file(path).unwrap(),
                };
                assert!(
                    definitions.placeable().next().is_some(),
                    "{}",
                    path.display()
                );
            }
            if folder == "heron_brush" {
                assert_eq!(game.display_name(), "Heron Brush");
            }
        }
    }

    #[test]
    fn neverball_starts_from_its_initial_map_and_mounts_its_models() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let neverball = read(&root.join("Neverball/GameConfig.cfg")).expect("it reads");
        let first = &neverball.formats[0];
        assert_eq!(first.name, "Quake3");
        assert_eq!(first.format, map_model::map_format::MapFormat::Quake3);
        assert!(
            first.initial_map.as_ref().is_some_and(|map| map.is_file()),
            "{:?}",
            first.initial_map
        );
        // The editor models its FGD names live beside the profile, under the game's files.
        let own = neverball.directory.join("assets");
        assert!(own.join("__tb_info_player_start.obj").is_file());
        assert_eq!(neverball.asset_roots(Path::new(""), ""), vec![own.clone()]);
        let install =
            std::env::temp_dir().join(format!("heron-neverball-data-{}", std::process::id()));
        assert_eq!(
            neverball.asset_roots(&install, ""),
            vec![own, install.clone()]
        );
        let quake2 = read(&root.join("Quake2/GameConfig.cfg")).expect("it reads");
        assert_eq!(
            quake2.formats[0].format,
            map_model::map_format::MapFormat::Quake2
        );
    }

    #[test]
    fn quetoo_leaves_its_normal_and_specular_maps_out_of_the_materials() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let quetoo = read(&root.join("Quetoo/GameConfig.cfg")).expect("it reads");
        for name in ["base1/wall_norm", "base1/WALL_SPEC", "sky/x_glow"] {
            assert!(quetoo.excludes_material(name), "{name}");
        }
        for name in ["base1/wall", "common/caulk", "normal/floor"] {
            assert!(!quetoo.excludes_material(name), "{name}");
        }
        let quake = read(&root.join("Quake/GameConfig.cfg")).expect("it reads");
        assert!(!quake.excludes_material("base1/wall_norm"));
    }

    #[test]
    fn game_roots_follow_the_profile_then_explicit_mod_order() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let quake = read(&root.join("Quake/GameConfig.cfg")).unwrap();
        let install = std::env::temp_dir().join(format!("heron-game-roots-{}", std::process::id()));
        assert_eq!(
            quake.asset_roots(&install, "mod_a; mod_b;mod_a"),
            vec![
                install.join("id1"),
                install.clone(),
                install.join("mod_b"),
                install.join("mod_a")
            ]
        );
        assert_eq!(
            quake.asset_roots(&install.join("id1"), ""),
            vec![install.join("id1")]
        );
        assert!(quake.asset_roots(Path::new(""), "mod_a").is_empty());
    }

    /// OpenArena under the Quake 3 profile: there is no `baseq3`, so `baseoa` is mounted
    /// in its place, and naming it in Mods as well does not mount it twice.
    #[test]
    fn a_missing_search_path_gives_way_to_a_stand_in() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let quake3 = read(&root.join("Quake3/GameConfig.cfg")).expect("it reads");
        assert_eq!(quake3.search_path_alternatives, vec!["baseoa"]);
        let install = std::env::temp_dir().join(format!("heron-openarena-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&install);
        std::fs::create_dir_all(install.join("baseoa")).expect("baseoa");
        std::fs::write(install.join("baseoa/pak0.pk3"), b"").expect("a package");

        let base = quake3.base_folder(&install).expect("a base folder");
        assert!(base.substituted());
        assert_eq!(
            (base.configured.as_str(), base.mounted.as_str()),
            ("baseq3", "baseoa")
        );
        let roots = vec![install.join("baseoa"), install.clone()];
        assert_eq!(quake3.asset_roots(&install, ""), roots);
        assert_eq!(
            quake3.asset_roots(&install, "baseoa"),
            vec![install.clone(), install.join("baseoa")]
        );
        assert_eq!(quake3.base_folder(&install.join("baseoa")), None);

        // Once there is a baseq3 it is what is mounted.
        std::fs::create_dir_all(install.join("baseq3")).expect("baseq3");
        assert!(!quake3.base_folder(&install).expect("a base").substituted());
        let _ = std::fs::remove_dir_all(&install);
    }

    /// A profile with no stand-in of its own takes the one folder that holds packages,
    /// and none when there are several to choose from.
    #[test]
    fn the_only_folder_with_packages_stands_in_for_a_missing_search_path() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let quake = read(&root.join("Quake/GameConfig.cfg")).expect("it reads");
        let install = std::env::temp_dir().join(format!("heron-lone-pak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&install);
        std::fs::create_dir_all(install.join("docs")).expect("docs");
        std::fs::write(install.join("docs/readme.txt"), b"").expect("a text");
        std::fs::create_dir_all(install.join("lq1")).expect("lq1");
        std::fs::write(install.join("lq1/PAK0.PAK"), b"").expect("a package");
        let base = quake.base_folder(&install).expect("a base folder");
        assert_eq!(
            (base.configured.as_str(), base.mounted.as_str()),
            ("id1", "lq1")
        );

        std::fs::create_dir_all(install.join("other")).expect("other");
        std::fs::write(install.join("other/pak0.pak"), b"").expect("a package");
        let base = quake.base_folder(&install).expect("a base folder");
        assert!(!base.substituted(), "two candidates, so neither is guessed");
        let _ = std::fs::remove_dir_all(&install);
    }

    #[test]
    fn a_search_path_is_found_whatever_its_case_on_disk() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let heretic2 = read(&root.join("Heretic2/GameConfig.cfg")).expect("it reads");
        assert_eq!(heretic2.search_path.as_deref(), Some("base"));
        // The footstep material every .m8 carries has ticks of its own.
        assert_eq!(heretic2.surface_flag_names[10], "tall_wall");
        assert_eq!(heretic2.surface_flag_names[24], "metal");
        assert_eq!(heretic2.surface_flag_names[25], "stone");
        // item_spitter's model expression once used `=>`, which does not parse.
        let fgd = heretic2.definition_file().expect("the profile has its FGD");
        let definitions = map_model::fgd::read_fgd_file(&fgd).expect("it reads");
        assert!(
            definitions.warnings.is_empty(),
            "{:?}",
            definitions.warnings
        );
        // The demo's installer writes `Base`.
        let install = std::env::temp_dir().join(format!("heron-h2-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&install);
        std::fs::create_dir_all(install.join("Base")).expect("mkdir");
        // On a case-insensitive filesystem both spellings address the same directory.
        // Compare resolved locations while still checking the mount order and count.
        let resolved = |paths: Vec<PathBuf>| {
            paths
                .into_iter()
                .map(|path| path.canonicalize().expect("existing asset root"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            resolved(heretic2.asset_roots(&install, "")),
            resolved(vec![install.join("Base"), install.clone()])
        );
        // A game path that is the base folder itself is not given it twice.
        assert_eq!(
            heretic2.asset_roots(&install.join("Base"), ""),
            vec![install.join("Base")]
        );
        std::fs::remove_dir_all(&install).expect("cleanup");
    }

    #[test]
    fn a_config_gives_its_name_formats_and_definitions() {
        let config = written("read");
        let game = read(&config).expect("it reads");

        assert_eq!(game.name, "example");
        assert_eq!(game.icon, Some(config.parent().unwrap().join("badge.png")));
        let formats: Vec<map_model::map_format::MapFormat> =
            game.formats.iter().map(|format| format.format).collect();
        assert_eq!(
            formats,
            vec![
                map_model::map_format::MapFormat::Valve,
                map_model::map_format::MapFormat::Standard
            ],
            "in the order the config lists them"
        );
        assert!(
            game.formats[0]
                .initial_map
                .as_ref()
                .is_some_and(|path| path.ends_with("initial_valve.map")),
            "the first format starts a new map from the one it names"
        );
        assert_eq!(game.formats[1].initial_map, None);
        assert_eq!(game.definitions.len(), 1);
        assert!(game.definitions[0].ends_with("example.fgd"));
        assert_eq!(game.materials_root.as_deref(), Some("textures"));
        assert_eq!(game.clip_material.as_deref(), Some("clip"));
        assert_eq!(game.skip_material.as_deref(), Some("skip"));

        // The faceattribs flag names carry through in bit order, unused slots and all.
        assert_eq!(game.surface_flag_names, vec!["light", "slick"]);
        assert_eq!(game.content_flag_names, vec!["solid", "", "detail"]);
        // And a flag tag's names became the bitmask.
        let detail = game.face_tags.iter().find(|t| t.name == "Detail").unwrap();
        assert!(detail.matches_flags(1 << 2));

        let _ = std::fs::remove_dir_all(config.parent().expect("it has a directory"));
    }

    #[test]
    fn a_definition_that_is_not_there_is_not_offered() {
        let config = written("definitions");
        let game = read(&config).expect("it reads");
        assert_eq!(game.definition_file(), None, "the fgd was never written");

        std::fs::write(&game.definitions[0], "@PointClass = info_player_start []\n")
            .expect("the fgd is written");
        assert_eq!(game.definition_file(), Some(game.definitions[0].clone()));

        let _ = std::fs::remove_dir_all(config.parent().expect("it has a directory"));
    }

    #[test]
    fn wrath_omits_commented_formats_and_templates_ignore_key_order() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let wrath = read(&root.join("Wrath/GameConfig.cfg")).unwrap();
        let names = wrath
            .formats
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Quake3 (Valve)", "Quake3 (legacy)"]);

        let input = r#"{
            "fileformats": [
                {"initialmap":"maps/room.map","format":"Valve"},
                {"format":"Standard",},
            ],
            "filesystem": {"packageformat": {"format":"Hexen2"}}
        }"#;
        let parsed = scene_export::gameconfig::parse(input, "test").unwrap();
        let formats = read_formats(Path::new("profile"), &parsed.file_formats);
        assert_eq!(formats.len(), 2);
        assert_eq!(
            formats[0].initial_map.as_deref(),
            Some(Path::new("profile/maps/room.map"))
        );
        assert!(formats[1].initial_map.is_none());
    }

    #[test]
    fn the_hexen2_profile_lists_its_own_dialect_before_valve() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gamedata");
        let hexen2 = read(&root.join("Hexen2/GameConfig.cfg")).expect("it reads");
        let formats: Vec<map_model::map_format::MapFormat> =
            hexen2.formats.iter().map(|format| format.format).collect();
        assert_eq!(
            formats,
            vec![
                map_model::map_format::MapFormat::Hexen2,
                map_model::map_format::MapFormat::Valve
            ]
        );
    }
}
