//! Packs the example maps, the files that go with them, the manual and the translations of
//! the editor into one compressed file, which `src/bundle.rs` reads.
//!
//! What is packed is listed in `bundled/*.txt`, one path from the root of the repository to a
//! line. The manual is every `docs/manual/<code>.md`.

use sha2::Digest;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The languages' files, compiled here for their tables.
macro_rules! languages {
    ($($file:ident $path:literal)*) => {
        $(#[path = $path]
        #[allow(dead_code)]
        mod $file;)*

        const TABLES: &[(&str, &[(&str, &str)])] = &[$((stringify!($file), $file::TABLE)),*];
    };
}

languages! {
    bg "src/i18n/bg.rs"
    cs "src/i18n/cs.rs"
    da "src/i18n/da.rs"
    de "src/i18n/de.rs"
    el "src/i18n/el.rs"
    es "src/i18n/es.rs"
    fi "src/i18n/fi.rs"
    fr "src/i18n/fr.rs"
    hr "src/i18n/hr.rs"
    hu "src/i18n/hu.rs"
    id "src/i18n/id.rs"
    it "src/i18n/it.rs"
    ja "src/i18n/ja.rs"
    ko "src/i18n/ko.rs"
    lt "src/i18n/lt.rs"
    nb "src/i18n/nb.rs"
    nl "src/i18n/nl.rs"
    pl "src/i18n/pl.rs"
    pt_br "src/i18n/pt_br.rs"
    ro "src/i18n/ro.rs"
    ru "src/i18n/ru.rs"
    sk "src/i18n/sk.rs"
    sl "src/i18n/sl.rs"
    sv "src/i18n/sv.rs"
    tr "src/i18n/tr.rs"
    uk "src/i18n/uk.rs"
    vi "src/i18n/vi.rs"
    zh "src/i18n/zh.rs"
    zh_tw "src/i18n/zh_tw.rs"
}

/// What the languages' files name. The editor's own is in `src/i18n.rs`.
#[allow(dead_code)]
enum PluralRule {
    NoPlural,
    OneOther,
    French,
    OneFewMany,
    EastSlavic,
    Polish,
    Slovenian,
    Lithuanian,
    Romanian,
}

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
    println!("cargo:rerun-if-changed=src/i18n");

    let maps = listed(&root, "maps.txt");
    // The browser has nowhere to unpack a project to and gets only the maps.
    let resources = if variable("CARGO_CFG_TARGET_ARCH") == "wasm32" {
        Vec::new()
    } else {
        let mut all = listed(&root, "lantern_lane.txt");
        all.extend(listed(&root, "motion_lab.txt"));
        all
    };

    let read = |files: Vec<(String, PathBuf)>| {
        for (_, path) in &files {
            println!("cargo:rerun-if-changed={}", path.display());
        }
        on_all_cores(&files, |(name, path)| {
            let bytes = std::fs::read(path);
            pack(
                name,
                bytes.unwrap_or_else(|why| panic!("{}: {why}", path.display())),
            )
        })
    };
    let keys: BTreeSet<&str> = TABLES
        .iter()
        .flat_map(|(_, table)| table.iter().map(|(key, _)| *key))
        .collect();
    let mut blob = Vec::new();
    let mut places = HashMap::new();
    let mut code = String::new();
    for (table, files) in [
        ("MAPS", read(maps)),
        ("RESOURCES", read(resources)),
        ("MANUALS", read(manuals(&root))),
        (
            "TRANSLATED",
            vec![pack("keys", joined(keys.iter().copied()))],
        ),
        (
            "TRANSLATIONS",
            on_all_cores(TABLES, |(file, table)| {
                let table: HashMap<&str, &str> = table.iter().copied().collect();
                let line = |key: &&str| table.get(key).copied().unwrap_or("");
                pack(file, joined(keys.iter().map(line)))
            }),
        ),
    ] {
        let _ = writeln!(code, "#[cfg_attr(target_arch = \"wasm32\", allow(dead_code))]\npub static {table}: [Packed; {}] = [", files.len());
        for file in files {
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

/// The texts one after another, with a zero between them.
fn joined<'a>(texts: impl Iterator<Item = &'a str>) -> Vec<u8> {
    let texts: Vec<&str> = texts.collect();
    assert!(texts.iter().all(|text| !text.contains('\0')));
    texts.join("\0").into_bytes()
}

/// `work` on every item, on all cores, with the results in the order of the items.
fn on_all_cores<T: Sync>(items: &[T], work: impl Fn(&T) -> File + Sync) -> Vec<File> {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let take = || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                return done;
            };
            done.push((at, work(item)));
        }
    };
    let mut all: Vec<(usize, File)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(take)).collect();
        let done = workers.into_iter().map(|worker| worker.join());
        done.flat_map(|files| files.expect("a file could not be packed"))
            .collect()
    });
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, file)| file).collect()
}

fn pack(name: &str, bytes: Vec<u8>) -> File {
    let mut packer = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let packed = packer
        .write_all(&bytes)
        .and_then(|()| packer.finish())
        .unwrap_or_else(|why| panic!("{name}: {why}"));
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
