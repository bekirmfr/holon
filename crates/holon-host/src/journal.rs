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
//! finds it and writes nothing (`Replay`, read through meanwhile); whoever opened the store writes
//! it back (`Replay::write_back`), synced, once it may write: a start, once nothing can refuse it,
//! so a refused start changes nothing (holon's main.rs).
//!
//! The file grows to `SEGMENT` bytes, then a new one begins. A closed one is settled in the
//! background (`Settle::settle`, the server's thread every few seconds): each file it lists synced
//! (written seconds before, a sync then costs about 1.7 ms, and holds up no run), then the segment
//! removed. A value file gone meanwhile was packed (its pack synced first) or swept (nothing names
//! it): nothing to keep. The write-back writes every segment there back, then removes them.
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
//! failing) may leave one whole that nothing keeps on disk yet. So a process trusts as durable
//! only a value file it made durable itself: one a put finds whole that it didn't is noted here
//! as a written one is (a batched put), or synced with its name (a put not batched), before
//! anything names it (lib.rs, `FileStore::value_file`).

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
    /// Whether its last commit failed: until one goes through, what is noted only grows (the
    /// records stay noted for the next commit), so a caller that would put values without
    /// committing them commits them itself (`failing`).
    failing: bool,
    /// The tests' fault: the next commit writes this many of its bytes, then fails.
    #[cfg(test)]
    cut_next_write: Option<usize>,
}

/// What settles a store's closed segments, apart from the store (no store lock held).
#[derive(Clone)]
pub struct Settle {
    dir: PathBuf,
    closed: Arc<Mutex<Vec<Closed>>>,
}

fn segments(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found: Vec<PathBuf> = crate::listed(dir, fs::read_dir(dir))?.into_iter().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "journal")).collect();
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

/// What moving a journal file aside costs, said with each refusal.
const ASIDE: &str = "Moving the file out of the folder lets Holon start, but any flow whose saved state needs data only in that file is then paused as damaged when it starts.";

/// The journal refusing to open: the plain cause first, then what to do, in words a person reads.
/// A cause may carry the error under it in brackets. At worst that is the key store's words for a
/// record it can't open ("cut short", "changed, or not sealed", "sealed for another role") or the
/// system's for a write that failed ("Access is denied. (os error 5)", "There is not enough space
/// on the disk. (os error 112)"): never a value, a hash or a key.
fn refused(segment: &Path, cause: &str, todo: &str) -> io::Error {
    io::Error::other(format!("Holon can't open its storage folder: {cause}. The file is {}. It may hold recently saved data that is nowhere else, so it is left as it is. {todo} {ASIDE}", segment.display()))
}

/// A record that doesn't open: most likely the key file isn't the one the data was saved with.
/// What a person checks when the journal's data couldn't be written to its own files: at a start
/// (its refusal, below) and while the server runs (holon's `unsettled`, every two seconds).
pub const WRITABLE: &str = "Check that the storage folder can be written to and the disk isn't full";

const OTHER_KEYS: &str = "Start Holon with the key file it used when that data was saved.";

/// A record that opens but isn't whole: the key is right, so no other key file helps, and a crash
/// doesn't leave one (a record cut short by one fails its check and ends the replay).
const DAMAGED: &str = "A crash doesn't leave a file like this, so keep it as it is and report it to whoever looks after Holon.";

/// Each whole record of a segment, opened: its hash and its file's bytes, and where its sealed
/// bytes are in the segment (offset, length). A record that doesn't open, one too short to hold a
/// hash, or a segment that doesn't begin `MAGIC` (but for one cut short as it was begun) refuses.
fn opened(segment: &Path, bytes: &[u8], at_rest: &dyn AtRest) -> io::Result<Vec<(Vec<u8>, usize, usize)>> {
    if !bytes.starts_with(MAGIC) {
        if MAGIC.starts_with(bytes) {
            return Ok(Vec::new());
        }
        return Err(refused(segment, "a file in its journal folder isn't one Holon wrote", "Move the file somewhere else if it isn't Holon's."));
    }
    let mut out = Vec::new();
    for sealed in records(&bytes[MAGIC.len()..]) {
        let plain = at_rest.open(role::JOURNAL, sealed).map_err(|e| refused(segment, &format!("recently saved data in one of its files can't be read with this key file ({e})"), OTHER_KEYS))?;
        if plain.len() < 32 {
            return Err(refused(segment, "recently saved data in one of its files is damaged", DAMAGED));
        }
        let offset = sealed.as_ptr() as usize - bytes.as_ptr() as usize;
        out.push((plain.to_vec(), offset, sealed.len()));
    }
    Ok(out)
}

/// What a crash left in the journal, found as the store opened and not yet written back: where
/// each value's record is (its segment, offset and length), not its bytes, so it costs about 56
/// bytes a record for as long as it is kept (until `write_back`). A segment is read again when a
/// value in it is read, and when it is written back.
pub struct Replay {
    segments: Vec<PathBuf>,
    at: std::collections::HashMap<Hash, (u32, u64, u32)>,
}

impl Replay {
    /// Whether nothing was left.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// The file's bytes of the value `hash` the journal holds, if it holds it.
    pub fn read(&self, hash: &Hash, at_rest: &dyn AtRest) -> io::Result<Option<Vec<u8>>> {
        let Some(&(n, offset, len)) = self.at.get(hash) else { return Ok(None) };
        use std::io::{Read, Seek, SeekFrom};
        let segment = &self.segments[n as usize];
        at_rest.data_folder(segment)?;
        let mut file = fs::File::open(segment)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut sealed = vec![0; len as usize];
        file.read_exact(&mut sealed)?;
        let plain = at_rest.open(role::JOURNAL, &sealed)?;
        Ok(Some(plain[32..].to_vec()))
    }

    /// Write back what the crash left: each record, in the order written, handed to `restore`;
    /// the folder synced; then every segment removed. How many records.
    pub fn write_back(self, at_rest: &dyn AtRest, mut restore: impl FnMut(Hash, &[u8]) -> io::Result<()>) -> io::Result<usize> {
        let mut done = 0;
        for segment in &self.segments {
            at_rest.data_folder(segment)?;
            let bytes = fs::read(segment)?;
            for (plain, _, _) in opened(segment, &bytes, at_rest)? {
                restore(plain[..32].try_into().expect("32 bytes"), &plain[32..])?;
                done += 1;
            }
        }
        // The values written back are on disk, their names too, before the segments go.
        if let Some(dir) = self.segments.first().and_then(|s| s.parent()) {
            crate::sync_dir_of(dir)?;
        }
        for segment in &self.segments {
            remove(segment)?;
        }
        Ok(done)
    }
}

impl Journal {
    /// The journal under `values`, and what a crash left in it (`Replay`): every segment already
    /// there read, each record up to where a crash cut it opened and handed to `check`, and
    /// written nowhere. A record whole on disk that doesn't open, or that `check` refuses, stops
    /// the store from opening (see the top of this file): before anything is written, so a
    /// refusal leaves the folder as it was. What a crash left is written back by
    /// `Replay::write_back`, once whoever opened the store may write (a start: once nothing can
    /// refuse it).
    pub fn open(values: &Path, at_rest: Arc<dyn AtRest>, mut check: impl FnMut(Hash, &[u8]) -> io::Result<()>) -> io::Result<(Journal, Replay)> {
        let dir = values.join("journal");
        let found = segments(&dir)?;
        let mut at = std::collections::HashMap::new();
        for (n, segment) in found.iter().enumerate() {
            at_rest.data_folder(segment)?;
            let bytes = fs::read(segment)?;
            for (plain, offset, len) in opened(segment, &bytes, at_rest.as_ref())? {
                let hash: Hash = plain[..32].try_into().expect("32 bytes");
                check(hash, &plain[32..]).map_err(|e| match e.kind() {
                    io::ErrorKind::InvalidData => refused(segment, "recently saved data in one of its files is damaged", DAMAGED),
                    _ => e,
                })?;
                at.insert(hash, (n as u32, offset as u64, len as u32));
            }
        }
        let journal = Journal {
            dir,
            at_rest,
            current: None,
            next: 0,
            pending: Vec::new(),
            pending_files: Vec::new(),
            listed: Vec::new(),
            closed: Arc::default(),
            failing: false,
            #[cfg(test)]
            cut_next_write: None,
        };
        Ok((journal, Replay { segments: found, at }))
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

    /// The tests' crash: what was noted and not committed, gone with the process.
    #[cfg(test)]
    pub(crate) fn lose_pending(&mut self) {
        self.pending.clear();
        self.pending_files.clear();
    }

    /// Whether a value noted is not yet synced.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Whether its last commit failed, and none has gone through since.
    pub fn failing(&self) -> bool {
        self.failing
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
        #[cfg(test)]
        let cut = self.cut_next_write.take();
        #[cfg(not(test))]
        let cut: Option<usize> = None;
        let written = fs::OpenOptions::new().append(true).open(&*path).and_then(|mut file| {
            if let Some(n) = cut {
                file.write_all(&self.pending[..n.min(self.pending.len())])?;
                return Err(io::Error::other("the test's write cut short"));
            }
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
            self.failing = true;
            return Err(e);
        }
        self.failing = false;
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
        Err(e) if !crate::no_file_at(segment, &e) => Err(e),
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
        Err(e) if crate::no_file_at(file, &e) => Ok(()),
        Err(e) => Err(e),
    }
}

fn now_ns() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guards: a commit whose write fails partway is cut back to the segment's last synced length,
    /// so the next commit (which writes the failed one's records again) appends after whole
    /// records, and a replay restores every record of every commit that returned Ok.
    /// Why: the bytes a failed write left in the middle of a segment ended its replay there,
    /// dropping the commits after it, which their heads name (review of the journal, 2026-12-08).
    /// If it fails: Journal::commit doesn't cut back what a failed write left (`set_len`).
    #[test]
    fn a_commit_that_fails_partway_is_cut_back_and_the_next_kept() {
        let dir = std::env::temp_dir().join(format!("holon-journal-cut-{}-{}", std::process::id(), now_ns()));
        let values = dir.join("values");
        let at_rest = crate::test_seal::sealing();
        let (mut journal, _) = Journal::open(&values, Arc::clone(&at_rest), |_, _| Ok(())).unwrap();
        let hash = |i: u8| [i; 32];
        journal.note(&hash(1), b"first", values.join("1")).unwrap();
        journal.commit().unwrap();
        journal.note(&hash(2), b"second, its write cut", values.join("2")).unwrap();
        journal.cut_next_write = Some(10);
        assert!(!journal.failing());
        assert!(journal.commit().is_err());
        assert!(journal.failing(), "a commit failed: said until one goes through");
        journal.note(&hash(3), b"third", values.join("3")).unwrap();
        journal.commit().unwrap();
        assert!(!journal.failing(), "one went through");
        drop(journal);
        let mut restored = Vec::new();
        let (_, replay) = Journal::open(&values, Arc::clone(&at_rest), |_, _| Ok(())).unwrap();
        replay
            .write_back(at_rest.as_ref(), |h, bytes| {
                restored.push((h[0], bytes.to_vec()));
                Ok(())
            })
            .unwrap();
        assert_eq!(restored, vec![(1, b"first".to_vec()), (2, b"second, its write cut".to_vec()), (3, b"third".to_vec())]);
        fs::remove_dir_all(&dir).unwrap();
    }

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
