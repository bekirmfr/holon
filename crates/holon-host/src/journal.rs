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
//! A segment begins `MAGIC`; then each record: its length and the CRC-32 of that length and its
//! sealed bytes (4 bytes each, little-endian; zeros are no record's), then the value's hash and its file's bytes, sealed together by the
//! store's `AtRest` (`role::JOURNAL`): neither a value nor its hash is in the clear, as in its file
//! and its packs (at-rest-encryption-L4.md).
//!
//! What a crash leaves of a commit not synced is named by nothing (its head was never written),
//! and may be cut short, zeros, or some blocks of it and not others: replay stops a segment at the
//! first record short of its length or not its CRC. A record whole on disk is as it was written,
//! so one that doesn't open (the server's keys aren't the ones it was sealed with), or opens as
//! something other than its hash's value, or a segment that doesn't begin `MAGIC` (but for one cut
//! short as it was begun), stops the store from opening, the segment kept: values may be in it
//! that nothing else holds. A record damaged on disk after its commit was synced can't be told
//! from a crash's, and ends its segment's replay as one does.
//!
//! A value file is written unsynced, so a process stopped without its run's commit (killed, or
//! failing) may leave one whole that nothing keeps on disk yet; a put that finds it whole trusts
//! it. Opening the store syncs every value file written in the last `RECENT` (`sync_recent`):
//! longer than a system leaves a written file unflushed.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use holon_core::Hash;

use crate::{role, AtRest};

/// What a segment begins with.
pub const MAGIC: &[u8; 8] = b"HOLONJ1\n";

/// How many bytes a segment holds before a new one begins.
pub const SEGMENT: u64 = 1 << 20;

/// How far back opening the store syncs the value files written (`sync_recent`).
pub const RECENT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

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
    dir: PathBuf,
    closed: Arc<Mutex<Vec<Closed>>>,
}

fn segments(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = crate::listed(fs::read_dir(dir))?.into_iter().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "journal")).collect();
    found.sort();
    Ok(found)
}

/// Each whole record of a segment's bytes (after its `MAGIC`), still sealed, up to the first cut
/// short or not its CRC.
pub fn records(bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes")) as usize;
        let crc = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().expect("4 bytes"));
        let Some(end) = (at + 8).checked_add(len).filter(|e| *e <= bytes.len()) else { break };
        let sealed = &bytes[at + 8..end];
        if len == 0 || crc32(&bytes[at..at + 4], sealed) != crc {
            break;
        }
        out.push(sealed);
        at = end;
    }
    out
}

/// The CRC-32 of a record's length and sealed bytes: of zeros, not zero.
pub(crate) fn crc32(len: &[u8], sealed: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(len);
    crc.update(sealed);
    crc.sum()
}

/// The journal refusing to open, saying why in words a person reads.
fn refused(segment: &Path, why: &str) -> io::Error {
    io::Error::other(format!(
        "the store's journal file {} {why}, so the store won't open: it may hold values nothing else does. Start the server with the keys it was written with, or move the file aside if its values aren't needed",
        segment.display()
    ))
}

impl Journal {
    /// The journal under `values`: every segment already there handed to `restore` record by
    /// record, in the order written, up to where a crash cut it, then removed. A record whole on
    /// disk that doesn't open, or that `restore` refuses, stops the store from opening, the
    /// segment kept (see the top of this file).
    pub fn open(values: &Path, at_rest: Arc<dyn AtRest>, mut restore: impl FnMut(Hash, &[u8]) -> io::Result<()>) -> io::Result<Journal> {
        let dir = values.join("journal");
        let found = segments(&dir)?;
        for segment in &found {
            at_rest.data_folder(segment)?;
            let bytes = fs::read(segment)?;
            if bytes.starts_with(MAGIC) {
                for sealed in records(&bytes[MAGIC.len()..]) {
                    let plain = at_rest.open(role::JOURNAL, sealed).map_err(|e| refused(segment, &format!("holds a record this server's keys don't open ({e})")))?;
                    if plain.len() < 32 {
                        return Err(refused(segment, "holds a record too short to be a value"));
                    }
                    let hash: Hash = plain[..32].try_into().expect("32 bytes");
                    restore(hash, &plain[32..]).map_err(|e| refused(segment, &format!("holds a value that couldn't be written back ({e})")))?;
                }
            } else if !MAGIC.starts_with(&bytes) {
                return Err(refused(segment, "isn't one the server wrote"));
            }
        }
        // The values written back are on disk, their names too, before the segments go.
        if !found.is_empty() {
            crate::sync_dir_of(&dir)?;
        }
        for segment in &found {
            fs::remove_file(segment)?;
        }
        Ok(Journal { dir, at_rest, current: None, next: 0, pending: Vec::new(), pending_files: Vec::new(), listed: Vec::new(), closed: Arc::default() })
    }

    /// What settles its closed segments.
    pub fn settle(&self) -> Settle {
        Settle { dir: self.dir.clone(), closed: Arc::clone(&self.closed) }
    }

    /// Note a value written to `file` (without a sync) as `bytes`: kept once `commit` syncs.
    pub fn note(&mut self, hash: &Hash, bytes: &[u8], file: PathBuf) -> io::Result<()> {
        let mut plain = Vec::with_capacity(32 + bytes.len());
        plain.extend_from_slice(hash);
        plain.extend_from_slice(bytes);
        let sealed = self.at_rest.seal(role::JOURNAL, &plain)?;
        let len = u32::try_from(sealed.len()).map_err(|_| io::Error::other("a value too large for the store's journal"))?.to_le_bytes();
        self.pending.extend_from_slice(&len);
        self.pending.extend_from_slice(&crc32(&len, &sealed).to_le_bytes());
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
        let written = fs::OpenOptions::new().append(true).open(&*path).and_then(|mut file| {
            file.write_all(&self.pending)?;
            file.sync_data()
        });
        if let Err(e) = written {
            // What this commit wrote is cut back, so the next appends after the last synced record
            // (a record cut short in the middle would end a replay there, the records after it
            // lost). Failing that, the segment is closed: replay stops at the cut, and nothing
            // after it is named. The records stay noted, for the next commit to write.
            let cut = fs::OpenOptions::new().write(true).open(&*path).and_then(|file| {
                file.set_len(*len)?;
                file.sync_data()
            });
            if cut.is_err() {
                self.close();
            }
            return Err(e);
        }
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
    /// Sync every file a closed segment lists, and the folder naming them, then remove the
    /// segment: how many segments. One that fails stays, to be tried again.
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
            match sync_files(&closed.files).and_then(|()| crate::sync_dir_of(&self.dir)).and_then(|()| remove(&closed.segment)) {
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

/// Remove a settled segment: one already gone is done.
fn remove(segment: &Path) -> io::Result<()> {
    match fs::remove_file(segment) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Sync each file there of `files`: one gone was packed or swept since.
fn sync_files(files: &[PathBuf]) -> io::Result<()> {
    for file in files {
        sync_file(file)?;
    }
    Ok(())
}

fn sync_file(file: &Path) -> io::Result<()> {
    match fs::OpenOptions::new().write(true).open(file) {
        Ok(f) => f.sync_all(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Sync every file in `values` (not its folders) changed in the last `RECENT`, or later than now:
/// what a process stopped before its run's commit may have left whole but unsynced.
pub fn sync_recent(values: &Path) -> io::Result<usize> {
    let since = std::time::SystemTime::now().checked_sub(RECENT);
    let mut synced = 0;
    for entry in crate::listed(fs::read_dir(values))? {
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if !meta.is_file() {
            continue;
        }
        let recent = match (meta.modified(), since) {
            (Ok(at), Some(since)) => at >= since,
            _ => true,
        };
        if recent {
            sync_file(&entry.path())?;
            synced += 1;
        }
    }
    Ok(synced)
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
            let len = (b.len() as u32).to_le_bytes();
            bytes.extend_from_slice(&len);
            bytes.extend_from_slice(&crc32(&len, b).to_le_bytes());
            bytes.extend_from_slice(b);
        }
        assert_eq!(records(&bytes), vec![b"one".as_slice(), b"two two".as_slice()]);
        for cut in 0..bytes.len() {
            let n = records(&bytes[..cut]).len();
            assert_eq!(n, usize::from(cut >= 11), "cut at {cut}");
        }
        // Zeros where the second record's bytes should be (written, its blocks not): not its CRC.
        let mut zeroed = bytes.clone();
        zeroed[19..].fill(0);
        assert_eq!(records(&zeroed), vec![b"one".as_slice()]);
        // All zeros past the first (the file grown, nothing written): no record.
        let mut tail = bytes[..11].to_vec();
        tail.extend_from_slice(&[0u8; 64]);
        assert_eq!(records(&tail), vec![b"one".as_slice()]);
    }
}
