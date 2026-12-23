//! A zip archive written in memory: how the web build hands over an export, which on the
//! desktop is a folder of files. Each entry is deflated, unless that would not make it
//! smaller (a PNG), in which case it is stored.

use std::io::{self, Write as _};

/// One file of the archive: its path inside it, with `/` between folders, and its bytes.
pub struct Entry {
    pub path: String,
    pub contents: Vec<u8>,
}

/// The archive holding `entries`, in their order.
pub fn write(entries: &[Entry]) -> io::Result<Vec<u8>> {
    let count = u16::try_from(entries.len()).map_err(|_| too_large())?;
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for entry in entries {
        let length = zip_size(entry.contents.len())?;
        let name = entry.path.as_bytes();
        let name_len = u16::try_from(name.len()).map_err(|_| too_large())?;
        let offset = zip_size(out.len())?;
        let crc = crc32fast::hash(&entry.contents);
        let deflated = deflate(&entry.contents)?;
        let (method, data): (u16, &[u8]) = if deflated.len() < entry.contents.len() {
            (8, &deflated)
        } else {
            (0, &entry.contents)
        };
        let compressed = zip_size(data.len())?;
        // Local file header.
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // the name is UTF-8
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0x0021u16.to_le_bytes()); // date: 1980-01-01
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&compressed.to_le_bytes());
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // no extra field
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        // Its central directory record.
        directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        directory.extend_from_slice(&20u16.to_le_bytes()); // made by: 2.0
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&0x0800u16.to_le_bytes());
        directory.extend_from_slice(&method.to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&0x0021u16.to_le_bytes());
        directory.extend_from_slice(&crc.to_le_bytes());
        directory.extend_from_slice(&compressed.to_le_bytes());
        directory.extend_from_slice(&length.to_le_bytes());
        directory.extend_from_slice(&name_len.to_le_bytes());
        directory.extend_from_slice(&[0; 8]); // extra, comment, disk, internal attributes
        directory.extend_from_slice(&0u32.to_le_bytes()); // external attributes
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name);
    }
    let start = zip_size(out.len())?;
    let size = zip_size(directory.len())?;
    start
        .checked_add(size)
        .and_then(|n| n.checked_add(22))
        .ok_or_else(too_large)?;
    out.extend_from_slice(&directory);
    // End of central directory.
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]); // this disk, the disk the directory starts on
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // no comment
    Ok(out)
}

fn too_large() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Export exceeds ZIP32 limits")
}

fn zip_size(size: usize) -> io::Result<u32> {
    u32::try_from(size).map_err(|_| too_large())
}

/// Raw deflate, as a zip entry holds it.
fn deflate(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip32_does_not_wrap_the_name_byte_count() {
        let entries = [Entry {
            path: "ž".repeat(32768),
            contents: Vec::new(),
        }];
        assert_eq!(
            write(&entries).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    /// The archive read back with the asset loader's own zip reader, which checks the
    /// directory, the headers and each CRC.
    #[test]
    fn an_archive_reads_back_as_what_went_in() {
        let dir = std::env::temp_dir().join(format!("heron-zip-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let noise: Vec<u8> = (0..300u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let files = [
            ("level.tscn", "a level\n".repeat(200).into_bytes()),
            ("level/mesh 0.bin", noise),
            ("level/empty.bin", Vec::new()),
            ("textures/zeď.txt", b"wall".to_vec()),
        ];
        let entries = files.clone().map(|(path, contents)| Entry {
            path: path.into(),
            contents,
        });
        let archive = write(&entries).unwrap();
        let local = |n: usize| {
            let at = archive
                .windows(4)
                .enumerate()
                .filter(|(_, w)| *w == 0x0403_4b50u32.to_le_bytes())
                .nth(n)
                .unwrap()
                .0;
            u16::from_le_bytes([archive[at + 8], archive[at + 9]])
        };
        assert_eq!((local(0), local(1)), (8, 0), "one deflated, one stored");
        std::fs::write(dir.join("export.pk3"), &archive).unwrap();
        let mounted = map_model::asset_fs::AssetFileSystem::mount(std::slice::from_ref(&dir));
        assert!(mounted.warnings().is_empty(), "{:?}", mounted.warnings());
        for (path, contents) in &files {
            let read = mounted.resolve(path).unwrap().read();
            assert_eq!(read.as_ref(), Ok(contents), "{path}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        // Nothing but the end record.
        let empty = write(&[]).unwrap();
        assert_eq!(empty.len(), 22);
        assert_eq!(empty[..4], 0x0605_4b50u32.to_le_bytes());
    }

    /// The archive opens with the system's unzip and gives back what went in.
    #[test]
    fn an_archive_unzips_to_what_went_in() {
        let text = "a level\n".repeat(200).into_bytes();
        let noise: Vec<u8> = (0..300u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let archive = write(&[
            Entry {
                path: "level.tscn".into(),
                contents: text.clone(),
            },
            Entry {
                path: "level/mesh 0.bin".into(),
                contents: noise.clone(),
            },
        ])
        .unwrap();
        let unzip = std::process::Command::new("unzip").arg("-v").output();
        if !unzip.is_ok_and(|output| output.status.success()) {
            eprintln!("skipped: there is no unzip here");
            return;
        }
        let dir = std::env::temp_dir().join(format!("heron-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("export.zip");
        std::fs::write(&file, archive).unwrap();
        let status = std::process::Command::new("unzip")
            .arg("-q")
            .arg(&file)
            .arg("-d")
            .arg(&dir)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(std::fs::read(dir.join("level.tscn")).unwrap(), text);
        assert_eq!(std::fs::read(dir.join("level/mesh 0.bin")).unwrap(), noise);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
