//! Packs the example maps, the files that go with them and the manual into one compressed
//! file, which `src/bundle.rs` reads.
//!
//! What is packed is listed in `bundled/*.txt`, one path from the root of the repository to a
//! line. The manual is every `docs/manual/<code>.md`.

use sha2::Digest;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

struct File {
    name: String,
    digest: [u8; 32],
    length: usize,
    /// `None` when compressing it saves next to nothing, as with most images.
    packed: Option<Vec<u8>>,
    bytes: Vec<u8>,
}

fn main() {
    let root = Path::new(&variable("CARGO_MANIFEST_DIR")).join("../..");
    let out = PathBuf::from(variable("OUT_DIR"));
    println!("cargo:rerun-if-changed=build.rs");

    let maps = listed(&root, "maps.txt");
    // The browser has nowhere to unpack a project to and gets only the maps.
    let resources = if variable("CARGO_CFG_TARGET_ARCH") == "wasm32" {
        Vec::new()
    } else {
        let mut all = listed(&root, "lantern_lane.txt");
        all.extend(listed(&root, "motion_lab.txt"));
        all
    };

    let mut blob = Vec::new();
    let mut places = HashMap::new();
    let mut code = String::new();
    for (table, files) in [
        ("MAPS", maps),
        ("RESOURCES", resources),
        ("MANUALS", manuals(&root)),
    ] {
        let _ = writeln!(code, "pub static {table}: [Packed; {}] = [", files.len());
        for file in read_all(&files) {
            // A file that is in the bundle twice is stored once.
            let (start, end) = *places.entry(file.digest).or_insert_with(|| {
                let start = blob.len();
                blob.extend_from_slice(file.packed.as_ref().unwrap_or(&file.bytes));
                (start, blob.len())
            });
            let _ = writeln!(
                code,
                "    Packed::new({:?}, {start}..{end}, {}, {}, {:?}),",
                file.name,
                file.length,
                file.packed.is_some(),
                file.digest
            );
        }
        code.push_str("];\n");
    }
    write(&out.join("bundle.bin"), &blob);
    write(&out.join("bundle.rs"), code.as_bytes());
}

fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|why| panic!("{name}: {why}"))
}

/// The files of a list, each with the name it is installed under: its path without the
/// first folder.
fn listed(root: &Path, list: &str) -> Vec<(String, PathBuf)> {
    let list = root.join("crates/editor_core/bundled").join(list);
    let text =
        std::fs::read_to_string(&list).unwrap_or_else(|why| panic!("{}: {why}", list.display()));
    println!("cargo:rerun-if-changed={}", list.display());
    text.lines()
        .filter(|line| !line.is_empty())
        .map(|path| {
            let (_, name) = path
                .split_once('/')
                .unwrap_or_else(|| panic!("{path} is not in a folder"));
            (name.to_owned(), root.join(path))
        })
        .collect()
}

fn manuals(root: &Path) -> Vec<(String, PathBuf)> {
    let folder = root.join("docs/manual");
    println!("cargo:rerun-if-changed={}", folder.display());
    let entries =
        std::fs::read_dir(&folder).unwrap_or_else(|why| panic!("{}: {why}", folder.display()));
    let mut files: Vec<_> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let name = path.file_name()?.to_str()?.to_owned();
            // The files beside the translations are named in capitals.
            let code = name.strip_suffix(".md")?;
            code.starts_with(|c: char| c.is_ascii_lowercase())
                .then_some((name, path))
        })
        .collect();
    files.sort();
    files
}

/// Reads and compresses the files on all cores, in their order.
fn read_all(files: &[(String, PathBuf)]) -> Vec<File> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let work = || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some((name, path)) = files.get(at) else {
                return done;
            };
            done.push((at, read(name, path)));
        }
    };
    let mut all: Vec<(usize, File)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let done = workers.into_iter().map(|worker| worker.join());
        done.flat_map(|files| files.expect("a file could not be packed"))
            .collect()
    });
    all.sort_by_key(|(at, _)| *at);
    for (_, path) in files {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    all.into_iter().map(|(_, file)| file).collect()
}

fn read(name: &str, path: &Path) -> File {
    let bytes = std::fs::read(path).unwrap_or_else(|why| panic!("{}: {why}", path.display()));
    let mut packer = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let packed = packer
        .write_all(&bytes)
        .and_then(|()| packer.finish())
        .unwrap_or_else(|why| panic!("{}: {why}", path.display()));
    File {
        name: name.to_owned(),
        digest: sha2::Sha256::digest(&bytes).into(),
        length: bytes.len(),
        packed: (packed.len() < bytes.len() / 100 * 97).then_some(packed),
        bytes,
    }
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|why| panic!("{}: {why}", path.display()));
}
