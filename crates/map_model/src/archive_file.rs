//! Native positional archive reads. Keep the mounted handle, including after a
//! path replacement, and reject in-place changes on either side of the read.
use std::{fs::File, time::SystemTime};

#[derive(Debug)]
pub(crate) struct ArchiveFile {
    #[cfg(unix)]
    file: File,
    #[cfg(not(unix))]
    file: std::sync::Mutex<File>,
    stamp: (u64, Option<SystemTime>),
    kind: &'static str,
}

impl ArchiveFile {
    pub(crate) fn new(file: File, stamp: (u64, Option<SystemTime>), kind: &'static str) -> Self {
        Self {
            #[cfg(unix)]
            file,
            #[cfg(not(unix))]
            file: std::sync::Mutex::new(file),
            stamp,
            kind,
        }
    }

    fn check(&self, file: &File) -> Result<(), String> {
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if (metadata.len(), metadata.modified().ok()) != self.stamp {
            return Err(format!(
                "{} changed since mounting; reload game assets",
                self.kind
            ));
        }
        Ok(())
    }

    /// The caller validates the range and applies its format's size limits first.
    pub(crate) fn read(&self, offset: usize, len: usize) -> Result<Vec<u8>, String> {
        #[cfg(unix)]
        let file = &self.file;
        #[cfg(not(unix))]
        let mut file = self
            .file
            .lock()
            .map_err(|_| format!("{} read lock is poisoned", self.kind))?;
        #[cfg(not(unix))]
        let file = &mut *file;

        self.check(file)?;
        let mut bytes = vec![0; len];
        #[cfg(unix)]
        {
            // read_exact_at doesn't move the shared cursor, so concurrent
            // workers can read different members without serializing.
            use std::os::unix::fs::FileExt;
            file.read_exact_at(&mut bytes, offset as u64)
                .map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        {
            use std::io::{Read, Seek, SeekFrom};
            file.seek(SeekFrom::Start(offset as u64))
                .map_err(|e| e.to_string())?;
            file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        }
        self.check(file)?;
        Ok(bytes)
    }
}
