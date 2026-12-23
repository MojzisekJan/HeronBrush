//! The command line every frontend shares: the headless batch commands that run before
//! any window exists, and the positional `map [fgd] [materials]` arguments.
//!
//! The batch commands return an exit code instead of exiting, so a frontend decides when to leave and a
//! test can run them.

use std::path::PathBuf;

use crate::document::Document;
use crate::{plugin, plugin_manifest, world};

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Print the version and leave (`--version`, `-V`).
    Version,
    /// Manage a Defold project without opening a window.
    DefoldProject(Vec<String>),
    /// Print the usage and leave (`--help`, `-h`).
    Help,
    /// Serve the MCP protocol over stdio (`--mcp`).
    Mcp,
    /// A three-way `.map` merge for git (`--merge-map`).
    MergeMap(Vec<String>),
    /// A mesh turned into brushes (`--obj-to-map`).
    ObjToMap(Vec<String>),
    /// A PNG thumbnail of a map (`--render-preview`).
    RenderPreview(Vec<String>),
    /// A plugin script run over a map (`--run-script`).
    RunScript(Vec<String>),
    /// Open the editor on these files.
    Open(Positional),
}

/// The files the editor opens with, in the order they are most often wanted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Positional {
    /// The map; none shows the welcome screen.
    pub map: Option<PathBuf>,
    /// The entity definitions.
    pub fgd: Option<PathBuf>,
    /// The materials.
    pub materials: Option<PathBuf>,
}

/// Reads the arguments after the program name.
///
/// An empty argument is a placeholder for one that was skipped, not a path to nothing:
/// `heron map.map "" materials/` asks for materials and no entity definitions.
pub fn parse(args: &[String]) -> Command {
    let rest = || args.get(1..).unwrap_or_default().to_vec();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => Command::Version,
        Some("--help" | "-h") => Command::Help,
        Some("--defold-project") => Command::DefoldProject(rest()),
        Some("--mcp") => Command::Mcp,
        Some("--merge-map") => Command::MergeMap(rest()),
        Some("--obj-to-map") => Command::ObjToMap(rest()),
        Some("--render-preview") => Command::RenderPreview(rest()),
        Some("--run-script") => Command::RunScript(rest()),
        _ => {
            let path = |at: usize| args.get(at).filter(|a| !a.is_empty()).map(PathBuf::from);
            Command::Open(Positional {
                map: path(0),
                fgd: path(1),
                materials: path(2),
            })
        }
    }
}

/// The usage text, naming the program as it was installed.
pub fn usage(program: &str) -> String {
    format!(
        "Usage: {program} [map.map] [entities.fgd] [materials/]\n\
         \x20      an empty argument skips one: {program} map.map \"\" materials/\n\
         \x20      {program} --version | -V\n\
         \x20      {program} --mcp\n\
         \x20      {program} --defold-project <project> install|open|export|validate|reload\n\
         \x20      {program} --merge-map <base> <ours> <theirs> [<output>]\n\
         \x20      {program} --obj-to-map <in.obj> <out.map> [size] [thickness] [snap] [material]\n\
         \x20      {program} --render-preview <in.map> <out.png> [size]\n\
         \x20      {program} --run-script <script.rhai> <in.map> [out.map | --output FILE | --in-place] [key=value ...]"
    )
}

/// Runs a headless command. Returns the exit code, or `None` when the command opens the
/// editor (or serves MCP, which the frontend starts itself because it never returns).
pub fn run(command: &Command, program: &str, version: &str) -> Option<i32> {
    Some(match command {
        Command::Version => {
            println!("{version}");
            0
        }
        Command::Help => {
            println!("{version}\n\n{}", usage(program));
            0
        }
        Command::DefoldProject(args) => match crate::defold_addon::command(args) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("heron-brush: {e}");
                1
            }
        },
        Command::MergeMap(args) => merge_map(args, program),
        Command::ObjToMap(args) => obj_to_map(args, program),
        Command::RenderPreview(args) => render_preview(args, program),
        Command::RunScript(args) => run_script(args, program),
        Command::Mcp | Command::Open(_) => return None,
    })
}

/// Writes a PNG thumbnail of a map without opening an editor window: the same picture
/// the asset library shows, drawn in software.
pub fn render_preview(args: &[String], program: &str) -> i32 {
    let (input, output, size) = match args {
        [input, output] => (input, output, 512),
        [input, output, size] => {
            let sizes = crate::assets::PREVIEW_SIZES;
            match size.parse().ok().filter(|size| sizes.contains(size)) {
                Some(size) => (input, output, size),
                None => {
                    eprintln!(
                        "heron-brush preview: {size} is not a size from {} to {} pixels",
                        sizes.start(),
                        sizes.end()
                    );
                    return 2;
                }
            }
        }
        _ => {
            eprintln!("usage: {program} --render-preview <in.map> <out.png> [size]");
            return 2;
        }
    };
    let surface = match crate::assets::preview_file(std::path::Path::new(input), size) {
        Ok(Some(surface)) => surface,
        Ok(None) => {
            eprintln!("heron-brush preview: {input} has no brushes to draw");
            return 1;
        }
        Err(error) => {
            eprintln!("heron-brush preview: cannot open {input}: {error}");
            return 2;
        }
    };
    match surface.save_png(std::path::Path::new(output)) {
        Ok(()) => {
            println!("wrote {output} ({size}x{size})");
            0
        }
        Err(error) => {
            eprintln!("heron-brush preview: cannot write {output}: {error}");
            2
        }
    }
}

struct ScriptArgs<'a> {
    script_path: &'a str,
    input: &'a str,
    output: &'a str,
    overrides: Vec<&'a str>,
}

fn script_args(args: &[String]) -> Result<ScriptArgs<'_>, &'static str> {
    let [script, input, rest @ ..] = args else {
        return Err("expected a script and an input map");
    };
    let mut output = None;
    let mut overrides = Vec::new();
    let mut rest = rest.iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        let path = if arg == "--output" {
            rest.next()
                .filter(|p| !p.starts_with("--"))
                .ok_or("missing --output path")?
        } else if let Some(path) = arg.strip_prefix("--output=") {
            path
        } else if arg == "--in-place" {
            input.as_str()
        } else if arg.starts_with("--") {
            return Err("unknown script option");
        } else if arg.contains('=') {
            overrides.push(arg);
            continue;
        } else {
            arg
        };
        if path.is_empty() || output.replace(path).is_some() {
            return Err("expected a single non-empty output path or --in-place");
        }
    }
    // A filename such as label=copy.map could also be a valid text setting.
    // Never let that ambiguity silently select the default in-place write.
    if output.is_none()
        && overrides.iter().any(|arg| {
            std::path::Path::new(arg)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("map"))
        })
    {
        return Err(
            "use --output for a path containing '=' or --in-place for a map-valued setting",
        );
    }
    Ok(ScriptArgs {
        script_path: script,
        input,
        output: output.unwrap_or(input),
        overrides,
    })
}

/// Runs a plugin script over a `.map`, headless, with everything selected, and writes
/// the result to `<out.map>` (default `<in.map>`). `key=value` arguments answer the
/// settings the plugin's manifest declares. Use `--output` for names containing `=`.
pub fn run_script(args: &[String], program: &str) -> i32 {
    let ScriptArgs {
        script_path,
        input,
        output,
        overrides,
    } = match script_args(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("heron-brush script: {error}");
            eprintln!(
                "usage: {program} --run-script <script.rhai> <in.map> [out.map | --output FILE | --in-place] [key=value ...]"
            );
            return 2;
        }
    };
    let script = match std::fs::read_to_string(script_path) {
        Ok(script) => script,
        Err(error) => {
            eprintln!("heron-brush script: cannot read {script_path}: {error}");
            return 2;
        }
    };
    let manifest =
        plugin_manifest::Manifest::beside(std::path::Path::new(script_path)).unwrap_or_default();
    if let Err(error) = crate::plugins::check_path_enabled(std::path::Path::new(script_path)) {
        eprintln!("heron-brush script: {error}");
        return 2;
    }
    if !manifest.api_matches() {
        eprintln!(
            "heron-brush script: {script_path} asks for plugin API {}; this editor offers {}",
            manifest.api.unwrap_or_default(),
            plugin_manifest::API_VERSION,
        );
        return 2;
    }
    let mut document = match Document::open(input, world::WorldBounds::default()) {
        Ok(document) => document,
        Err(error) => {
            eprintln!("heron-brush script: cannot open {input}: {error}");
            return 2;
        }
    };
    let warnings = document.warnings();
    if !warnings.is_empty() {
        for warning in warnings {
            eprintln!("heron-brush script: {input}: {warning}");
        }
        // Opening can recover from invalid geometry by omitting brushes.
        // Never replace the original or an existing backup with that result.
        if !matches!(
            std::fs::symlink_metadata(output),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        ) {
            eprintln!("heron-brush script: the map needed repairs, specify a new output file");
            return 2;
        }
    }
    document.select_all();
    let mut settings = manifest.defaults();
    for over in overrides {
        let Some((key, value)) = over.split_once('=') else {
            continue;
        };
        let Some(slot) = settings.iter_mut().find(|(declared, _)| declared == key) else {
            eprintln!("heron-brush script: this plugin has no setting called {key}");
            return 2;
        };
        slot.1 = match &slot.1 {
            plugin_manifest::SettingValue::Number(_) => match value.parse::<f64>() {
                Ok(number) if number.is_finite() => plugin_manifest::SettingValue::Number(number),
                _ => {
                    eprintln!("heron-brush script: {key} needs a finite number, got {value}");
                    return 2;
                }
            },
            plugin_manifest::SettingValue::Check(_) => match value.to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" | "on" => plugin_manifest::SettingValue::Check(true),
                "false" | "no" | "0" | "off" => plugin_manifest::SettingValue::Check(false),
                _ => {
                    eprintln!("heron-brush script: {key} needs true or false, got {value}");
                    return 2;
                }
            },
            plugin_manifest::SettingValue::Text(_) => {
                plugin_manifest::SettingValue::Text(value.to_string())
            }
        };
    }
    match plugin::run_with(&mut document, &script, &settings) {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            if let Err(error) =
                file_store::write_atomic(std::path::Path::new(output), document.to_map_text())
            {
                eprintln!("heron-brush script: cannot write {output}: {error}");
                return 2;
            }
            0
        }
        Err(error) => {
            eprintln!("heron-brush script: {error}");
            1
        }
    }
}

/// A `git` merge driver for `.map` files: `--merge-map <base> <ours> <theirs> [<output>]`.
/// The output defaults to `<ours>`, git's `%A`. Conflicts kept as *ours* are printed and
/// make the exit code non-zero.
pub fn merge_map(args: &[String], program: &str) -> i32 {
    let (base, ours, theirs, output) = match args {
        [base, ours, theirs] => (base, ours, theirs, ours.clone()),
        [base, ours, theirs, output] => (base, ours, theirs, output.clone()),
        _ => {
            eprintln!("usage: {program} --merge-map <base> <ours> <theirs> [<output>]");
            eprintln!("       the output path defaults to <ours>, which is git's %A");
            return 2;
        }
    };
    let read = |path: &str| {
        std::fs::read_to_string(path)
            .map_err(|error| eprintln!("heron-brush merge: cannot read {path}: {error}"))
    };
    let (Ok(base), Ok(ours), Ok(theirs)) = (read(base), read(ours), read(theirs)) else {
        return 2;
    };
    match map_model::merge::merge_text(&base, &ours, &theirs) {
        Ok((merged, conflicts)) => {
            // Staged and renamed into place: the output is usually <ours> itself, which
            // a failed write must not leave truncated.
            if let Err(error) = file_store::write_atomic(std::path::Path::new(&output), merged) {
                eprintln!("heron-brush merge: cannot write {output}: {error}");
                return 2;
            }
            for conflict in &conflicts {
                eprintln!("heron-brush merge: {conflict}");
            }
            i32::from(!conflicts.is_empty())
        }
        Err(error) => {
            eprintln!("heron-brush merge: {error}");
            2
        }
    }
}

/// `--obj-to-map <in.obj> <out.map> [size] [thickness] [snap] [material]`: every triangle
/// of a mesh becomes a thin wedge brush (or `solid` grid boxes, or `layered` slabs).
pub fn obj_to_map(args: &[String], program: &str) -> i32 {
    let [source, output, rest @ ..] = args else {
        eprintln!(
            "usage: {program} --obj-to-map <in.obj> <out.map> [size] [thickness] [snap] [material]"
        );
        eprintln!("       size is what the model's longest side becomes, in map units;");
        eprintln!("       snap is the grid the corners are rounded onto, 0 for none;");
        eprintln!("       `layered` builds it as slabs of convex pieces, `solid` as grid boxes");
        return 2;
    };
    let text = match std::fs::read_to_string(source) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("{source}: {error}");
            return 2;
        }
    };
    let number = |at: usize| rest.get(at).and_then(|word| word.parse::<f64>().ok());
    let options = map_model::obj_to_brushes::Options {
        size: number(0).or(Some(256.0)),
        thickness: number(1).unwrap_or(4.0),
        snap: number(2).filter(|grid| *grid > 0.0),
        solid: rest.iter().any(|word| word == "solid"),
        layered: rest.iter().any(|word| word == "layered"),
        y_up: !rest.iter().any(|word| word == "z-up"),
        material: rest
            .get(3)
            .filter(|word| !matches!(word.as_str(), "solid" | "layered" | "z-up"))
            .cloned()
            .unwrap_or_else(|| "stone".to_string()),
        ..map_model::obj_to_brushes::Options::default()
    };
    let bounds = world::WorldBounds::default();
    let world =
        geometry_math::bbox::Bbox3d::from_scalars(-bounds.half_extent(), bounds.half_extent());
    let (brushes, report) = map_model::obj_to_brushes::brushes_from_obj(&text, &world, &options);
    if brushes.is_empty() {
        eprintln!(
            "{source}: {}",
            report.problem.unwrap_or("no brushes came out of it")
        );
        return 1;
    }
    let mut document = Document::new(bounds);
    document.add_brushes(brushes);
    match document.export_map_to(output, map_model::map_format::MapFormat::LOSSLESS) {
        Ok(()) => {
            let part = |n: usize, what: &str| {
                if n > 0 {
                    format!(", {n} {what}")
                } else {
                    String::new()
                }
            };
            println!(
                "wrote {output}: {} brushes from {} triangles{}{}{}",
                report.brushes,
                report.triangles,
                part(report.joined, "joined into a neighbour"),
                part(report.collapsed, "collapsed onto the grid"),
                part(report.dropped, "dropped"),
            );
            0
        }
        Err(error) => {
            eprintln!("{output}: {error}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flags_pick_their_command() {
        assert_eq!(parse(&args(&["-V"])), Command::Version);
        assert_eq!(parse(&args(&["--version"])), Command::Version);
        assert_eq!(parse(&args(&["-h"])), Command::Help);
        assert_eq!(parse(&args(&["--mcp"])), Command::Mcp);
        assert_eq!(
            parse(&args(&["--merge-map", "a", "b", "c"])),
            Command::MergeMap(args(&["a", "b", "c"]))
        );
        assert_eq!(
            parse(&args(&["--obj-to-map", "x.obj", "y.map"])),
            Command::ObjToMap(args(&["x.obj", "y.map"]))
        );
        assert_eq!(
            parse(&args(&["--render-preview", "m.map", "o.png", "64"])),
            Command::RenderPreview(args(&["m.map", "o.png", "64"]))
        );
        assert_eq!(
            parse(&args(&["--run-script", "s.rhai", "m.map"])),
            Command::RunScript(args(&["s.rhai", "m.map"]))
        );
    }

    #[test]
    fn positional_arguments_skip_empty_ones() {
        assert_eq!(parse(&[]), Command::Open(Positional::default()));
        assert_eq!(parse(&args(&[""])), Command::Open(Positional::default()));
        let Command::Open(open) = parse(&args(&["m.map", "", "textures"])) else {
            panic!()
        };
        assert_eq!(open.map, Some(PathBuf::from("m.map")));
        assert_eq!(open.fgd, None);
        assert_eq!(open.materials, Some(PathBuf::from("textures")));
        let Command::Open(open) = parse(&args(&["m.map", "q.fgd"])) else {
            panic!()
        };
        assert_eq!(open.fgd, Some(PathBuf::from("q.fgd")));
        assert_eq!(open.materials, None);
    }

    #[test]
    fn a_preview_tells_a_bad_size_and_a_bad_map_from_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("heron-cli-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let map = format!("{}/../../assets/crate.map", env!("CARGO_MANIFEST_DIR"));
        std::fs::write(path("broken.map"), "{ \"classname").unwrap();
        std::fs::write(path("empty.map"), "{\n\"classname\" \"worldspawn\"\n}\n").unwrap();
        let out = path("out.png");
        let preview = |map: &str, size: &str| render_preview(&args(&[map, &out, size]), "heron");
        for size in ["15", "2049", "4096", "-1", "big"] {
            assert_eq!(preview(&map, size), 2, "{size}");
        }
        assert_eq!(preview(&path("broken.map"), "64"), 2);
        assert_eq!(preview(&path("missing.map"), "64"), 2);
        assert_eq!(preview(&path("empty.map"), "64"), 1);
        assert_eq!(preview(&map, "64"), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_yes_or_no_setting_refuses_any_other_word() {
        let dir = std::env::temp_dir().join(format!("heron-cli-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        std::fs::write(
            path("plugin.toml"),
            "name = \"Check\"\n[[setting]]\nkey = \"on\"\nlabel = \"On\"\nkind = \"check\"\n",
        )
        .unwrap();
        std::fs::write(path("main.rhai"), "if setting(\"on\") { throw \"on\"; }").unwrap();
        let map = format!("{}/../../assets/crate.map", env!("CARGO_MANIFEST_DIR"));
        let script = |over: &str| {
            let out = path("out.map");
            run_script(
                &args(&[&path("main.rhai"), &map, "--output", &out, over]),
                "heron",
            )
        };
        assert_eq!(script("on=True"), 1);
        assert_eq!(script("on=yes"), 1);
        assert_eq!(script("on=OFF"), 0);
        assert_eq!(script("on=0"), 0);
        assert_eq!(script("on=ture"), 2);
        assert_eq!(script("on="), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_bad_batch_command_says_how_to_use_it() {
        assert_eq!(run(&Command::MergeMap(vec![]), "heron", "v"), Some(2));
        assert_eq!(run(&Command::ObjToMap(vec![]), "heron", "v"), Some(2));
        assert_eq!(run(&Command::RenderPreview(vec![]), "heron", "v"), Some(2));
        assert_eq!(run(&Command::RunScript(vec![]), "heron", "v"), Some(2));
        assert_eq!(
            run(&Command::Open(Positional::default()), "heron", "v"),
            None
        );
    }

    /// Run by [`failed_merge_output_preserves_the_previous_map`] in a child process whose
    /// files may not grow past 512 bytes; the merge then fails while writing.
    #[cfg(unix)]
    #[test]
    #[ignore = "a helper the test below runs in a child process"]
    fn failed_merge_output_helper() {
        let Ok(dir) = std::env::var("HERON_MERGE_LIMIT_DIR") else {
            return;
        };
        // SAFETY: plain libc calls on this process's own signal disposition and limit.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let limit = libc::rlimit {
                rlim_cur: 512,
                rlim_max: 512,
            };
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
        }
        let path = |name: &str| format!("{dir}/{name}");
        let code = merge_map(
            &[path("base.map"), path("ours.map"), path("theirs.map")],
            "heron",
        );
        assert_eq!(code, 2);
    }

    #[cfg(unix)]
    #[test]
    fn failed_merge_output_preserves_the_previous_map() {
        let map = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/crate.map");
        let original = std::fs::read(&map).unwrap();
        assert!(original.len() > 512);
        let dir = std::env::temp_dir().join(format!("heron-merge-limit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["base.map", "ours.map", "theirs.map"] {
            std::fs::write(dir.join(name), &original).unwrap();
        }
        // Its output goes through pipes: the size limit also applies to a regular file
        // standing in for stdout.
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "cli::tests::failed_merge_output_helper",
            ])
            .env("HERON_MERGE_LIMIT_DIR", &dir)
            .output()
            .unwrap();
        let after = std::fs::read(dir.join("ours.map")).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            child.status.success(),
            "{}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert_eq!(after, original);
    }

    #[test]
    fn script_paths_and_settings_have_unambiguous_destinations() {
        let parse = |rest: &[&str]| {
            let mut list = args(&["s=1.rhai", "m=2.map"]);
            list.extend(args(rest));
            script_args(&list).map(|p| {
                assert_eq!((p.script_path, p.input), ("s=1.rhai", "m=2.map"));
                (p.output.to_owned(), p.overrides.join(" "))
            })
        };
        assert_eq!(parse(&[]).unwrap(), ("m=2.map".into(), "".into()));
        assert_eq!(
            parse(&["count=2"]).unwrap(),
            ("m=2.map".into(), "count=2".into())
        );
        assert_eq!(
            parse(&["label=a=b", "copy.map"]).unwrap(),
            ("copy.map".into(), "label=a=b".into())
        );
        assert_eq!(
            parse(&["--output", "label=test.map", "n=1"]).unwrap(),
            ("label=test.map".into(), "n=1".into())
        );
        assert_eq!(
            parse(&["--output=copy=2.map"]).unwrap(),
            ("copy=2.map".into(), "".into())
        );
        assert_eq!(
            parse(&["--in-place", "label=test.map"]).unwrap(),
            ("m=2.map".into(), "label=test.map".into())
        );
        for invalid in [
            &["label=test.MAP"][..],
            &["count=1", "label=test.map"],
            &["--output"],
            &["--output="],
            &["--output", "--in-place"],
            &["--in-place", "out.map"],
            &["copy.map", "--output=other.map"],
        ] {
            assert!(parse(invalid).is_err(), "{invalid:?}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn script_output_with_equals_preserves_input_even_for_a_declared_key() {
        let root = std::env::temp_dir().join(format!("heron-script-equals-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let script = root.join("script=one.rhai");
        let input = root.join("in=one.map");
        let output = root.join("out=two.map");
        std::fs::write(&script, "let x = 1;").unwrap();
        std::fs::write(
            root.join("plugin.toml"),
            "[[setting]]\nkey = \"label\"\nkind = \"text\"\n",
        )
        .unwrap();
        let original = "// preserve these bytes\n{\n\"classname\" \"worldspawn\"\n}\n";
        std::fs::write(&input, original).unwrap();
        let mut args = vec![
            script.display().to_string(),
            input.display().to_string(),
            "label=test.map".into(),
        ];
        assert_eq!(run_script(&args, "heron"), 2);
        assert_eq!(std::fs::read_to_string(&input).unwrap(), original);
        args.extend(["--output".to_string(), output.display().to_string()]);
        assert_eq!(run_script(&args, "heron"), 0);
        assert!(Document::open(&output, Default::default()).is_ok());
        assert_eq!(std::fs::read_to_string(&input).unwrap(), original);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn script_preserves_the_original_when_open_drops_a_brush() {
        let root = std::env::temp_dir().join(format!("heron-script-repair-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("noop.rhai");
        let input = root.join("original.map");
        let output = root.join("repaired.map");
        std::fs::write(&script, "let x = 1;").unwrap();
        let original = r#"{
"classname" "worldspawn"
{
( 0 0 0 ) ( 0 0 32 ) ( 0 32 32 ) stone 0 0 0 1 1
}
}
"#;
        std::fs::write(&input, original).unwrap();
        let document = Document::open(&input, Default::default()).unwrap();
        assert!(document
            .warnings()
            .iter()
            .any(|w| w.contains("dropped a brush")));
        let mut args = vec![script.display().to_string(), input.display().to_string()];
        assert_eq!(run_script(&args, "heron"), 2);
        args.push(root.join(".").join("original.map").display().to_string());
        assert_eq!(run_script(&args, "heron"), 2);
        args[2] = output.display().to_string();
        std::fs::write(&output, "existing backup").unwrap();
        assert_eq!(run_script(&args, "heron"), 2);
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "existing backup");
        std::fs::remove_file(&output).unwrap();
        assert_eq!(run_script(&args, "heron"), 0);
        assert!(Document::open(&output, Default::default())
            .unwrap()
            .warnings()
            .is_empty());
        assert_eq!(std::fs::read_to_string(&input).unwrap(), original);
        args.remove(1);
        assert_eq!(run_script(&args, "heron"), 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn render_preview_writes_a_png() {
        let map = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/crate.map");
        let out =
            std::env::temp_dir().join(format!("heron-cli-preview-{}.png", std::process::id()));
        let code = render_preview(
            &[
                map.display().to_string(),
                out.display().to_string(),
                "32".into(),
            ],
            "heron",
        );
        assert_eq!(code, 0);
        assert!(std::fs::metadata(&out)
            .map(|m| m.len() > 0)
            .unwrap_or(false));
        let _ = std::fs::remove_file(out);
    }
}
