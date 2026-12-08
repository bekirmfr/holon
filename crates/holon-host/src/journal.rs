//! The values a run put, kept on disk with one sync for the run, not one for each value's file.
//!
//! A value is a file of its own (`values/<name>`), and was written as one: a temp file, synced,
//! renamed in. A sync costs about 7 ms on Windows (NTFS, measured 2026-12-08: 7.5 ms a value file
//! written so, 0.6 ms without the sync), and a run that writes a few collection entries puts about
//! 30 values (a trie's nodes on the way to each entry, and the snapshot): two thirds of its time
//! went to those syncs (holon-hq's /add: 384 ms, 280 of them putting values).
//!
//! A run's values are now written as their files without a sync, and each is also appended here,
//! as its file holds it (sealed): one sync of this file, at the end of the run's puts
//! (`commit`), makes them all safe before anything durable names them (its state head, its
//! record). A crash before a value's own file reached the disk leaves it here: opening the store
//! writes it again (`replay`), synced, before anything reads the store.
//!
//! The file grows to `SEGMENT` bytes, then a new one begins. A closed one is settled in the
//! background (`Settle::settle`, the server's thread every few seconds): each file it lists synced
//! (written seconds before, a sync then costs about 1.7 ms, and holds up no run), then the segment
//! removed. A value file gone meanwhile was packed (its pack synced first) or swept (nothing names
//! it): nothing to keep. Opening the store replays every segment there, then removes them.
//!
//! A segment begins `MAGIC`; then each record: its length (4 bytes, little-endian), then the value's
//! hash and its file's bytes, sealed together by the store's `AtRest` (`role::JOURNAL`): neither a
//! value nor its hash is in the clear, as in its file and its packs (at-rest-encryption-L4.md).
//! A record cut short by a crash is the last one written, never synced, so named by nothing:
//! replay stops at the first record that is short, doesn't open, or isn't its hash's value.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use holon_core::Hash;

use crate::{role, AtRest};

/// What a segment begins with.
pub const MAGIC: &[u8; 8] = b"HOLONJ1\n";

/// How many bytes a segment holds before a new one begins.
pub const SEGMENT: u64 = 1 << 20;

/// A closed segment, and the value files its records were written to.
struct Closed {
    segment: PathBuf,
    files: Vec<PathBuf>,
}

/// The journal of a store's values folder: the segment being written, and the closed ones not yet
/// settled.
pub struct Journal {
    dir: PathBuf,
    at_rest: Arc<dyn AtRest>,
    /// The segment being written and its length: opened for each commit and closed after, so no
    /// handle holds the values folder (Windows renames no folder with a file open in it).
    current: Option<(PathBuf, u64)>,
    next: u64,
    /// The records not yet written, and the files they were put to.
    pending: Vec<u8>,
    pending_files: Vec<PathBuf>,
    /// The files the current segment's records were put to.
    listed: Vec<PathBuf>,
    closed: Arc<Mutex<Vec<Closed>>>,
}

/// What settles a store's closed segments, apart from the store (no store lock held).
#[derive(Clone)]
pub struct Settle {
    closed: Arc<Mutex<Vec<Closed>>>,
}

fn segments(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = crate::listed(fs::read_dir(dir))?.into_iter().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "journal")).collect();
    found.sort();
    Ok(found)
}

/// Each whole record of a segment's bytes (after its `MAGIC`), still sealed, up to the first cut
/// short.
pub fn records(bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 4 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes")) as usize;
        let Some(end) = (at + 4).checked_add(len).filter(|e| *e <= bytes.len()) else { break };
        out.push(&bytes[at + 4..end]);
        at = end;
    }
    out
}

impl Journal {
    /// The journal under `values`: every segment already there handed to `restore` record by
    /// record, in the order written (it stops a segment at the first record it refuses: cut short
    /// by a crash), each removed once `restore` has taken all of it. A segment that can't be read
    /// stops the store from opening: values may be in it that nothing else holds.
    pub fn open(values: &Path, at_rest: Arc<dyn AtRest>, mut restore: impl FnMut(Hash, &[u8]) -> io::Result<bool>) -> io::Result<Journal> {
        let dir = values.join("journal");
        for segment in segments(&dir)? {
            let mut bytes = Vec::new();
            at_rest.data_folder(&segment)?;
            fs::File::open(&segment)?.read_to_end(&mut bytes)?;
            if bytes.starts_with(MAGIC) {
                for sealed in records(&bytes[MAGIC.len()..]) {
                    let Ok(plain) = at_rest.open(role::JOURNAL, sealed) else { break };
                    if plain.len() < 32 {
                        break;
                    }
                    let hash: Hash = plain[..32].try_into().expect("32 bytes");
                    if !restore(hash, &plain[32..])? {
                        break;
                    }
                }
            }
            fs::remove_file(&segment)?;
        }
        Ok(Journal { dir, at_rest, current: None, next: 0, pending: Vec::new(), pending_files: Vec::new(), listed: Vec::new(), closed: Arc::default() })
    }

    /// What settles its closed segments.
    pub fn settle(&self) -> Settle {
        Settle { closed: Arc::clone(&self.closed) }
    }

    /// Note a value written to `file` (without a sync) as `bytes`: kept once `commit` syncs.
    pub fn note(&mut self, hash: &Hash, bytes: &[u8], file: PathBuf) -> io::Result<()> {
        let mut plain = Vec::with_capacity(32 + bytes.len());
        plain.extend_from_slice(hash);
        plain.extend_from_slice(bytes);
        let sealed = self.at_rest.seal(role::JOURNAL, &plain)?;
        self.pending.extend_from_slice(&(sealed.len() as u32).to_le_bytes());
        self.pending.extend_from_slice(&sealed);
        self.pending_files.push(file);
        Ok(())
    }

    /// Whether a value noted is not yet synced.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Write the values noted since the last commit, and sync them: one sync for all of them.
    pub fn commit(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        if self.current.is_none() {
            crate::create_private_dir(&self.dir)?;
            let path = self.dir.join(format!("{:016x}-{:08x}.journal", now_ns(), self.next));
            self.next += 1;
            let mut options = fs::OpenOptions::new();
            options.append(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&path)?;
            #[cfg(not(unix))]
            crate::restrict_to_owner(&path)?;
            file.write_all(MAGIC)?;
            crate::sync_dir_of(&path)?;
            self.current = Some((path, MAGIC.len() as u64));
        }
        let (path, len) = self.current.as_mut().expect("just opened");
        let mut file = fs::OpenOptions::new().append(true).open(&*path)?;
        file.write_all(&self.pending)?;
        file.sync_data()?;
        drop(file);
        *len += self.pending.len() as u64;
        self.pending.clear();
        self.listed.append(&mut self.pending_files);
        if *len >= SEGMENT {
            let segment = path.clone();
            self.current = None;
            let files = std::mem::take(&mut self.listed);
            self.closed.lock().unwrap_or_else(PoisonError::into_inner).push(Closed { segment, files });
        }
        Ok(())
    }
}

impl Journal {
    /// Close the segment being written, to be settled with the others: the next commit begins
    /// another.
    pub fn close(&mut self) {
        if let Some((segment, _)) = self.current.take() {
            let files = std::mem::take(&mut self.listed);
            self.closed.lock().unwrap_or_else(PoisonError::into_inner).push(Closed { segment, files });
        }
    }
}

impl Settle {
    /// Sync every file a closed segment lists, then remove the segment: how many segments. One
    /// that fails stays, to be tried again.
    pub fn settle(&self) -> io::Result<usize> {
        let taken: Vec<Closed> = std::mem::take(&mut *self.closed.lock().unwrap_or_else(PoisonError::into_inner));
        let mut done = 0;
        let mut left = Vec::new();
        let mut failed = None;
        for closed in taken {
            if failed.is_some() {
                left.push(closed);
                continue;
            }
            match sync_files(&closed.files).and_then(|()| fs::remove_file(&closed.segment)) {
                Ok(()) => done += 1,
                Err(e) => {
                    failed = Some(e);
                    left.push(closed);
                }
            }
        }
        if !left.is_empty() {
            let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
            left.append(&mut closed);
            *closed = left;
        }
        failed.map_or(Ok(done), Err)
    }
}

/// Sync each file there of `files`: one gone was packed or swept since.
fn sync_files(files: &[PathBuf]) -> io::Result<()> {
    for file in files {
        match fs::OpenOptions::new().write(true).open(file) {
            Ok(f) => f.sync_all()?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn now_ns() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record cut short by a crash ends the replay there; the records before it are whole.
    #[test]
    fn a_record_cut_short_ends_the_replay() {
        let mut bytes = Vec::new();
        for b in [b"one".as_slice(), b"two two".as_slice()] {
            bytes.extend_from_slice(&(b.len() as u32).to_le_bytes());
            bytes.extend_from_slice(b);
        }
        assert_eq!(records(&bytes), vec![b"one".as_slice(), b"two two".as_slice()]);
        for cut in 0..bytes.len() {
            let n = records(&bytes[..cut]).len();
            assert_eq!(n, usize::from(cut >= 7), "cut at {cut}");
        }
    }
}
