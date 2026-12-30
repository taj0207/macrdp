//! Files and images over the clipboard, both ways: the parts that don't talk to the network.

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use ironrdp::cliprdr::pdu::{
    ClipboardFileAttributes, FileContentsFlags, FileContentsRequest, FileContentsResponse, FileDescriptor,
};

/// Asked for at a time. Small, because the picture waits behind each piece.
const PIECE: u32 = 256 * 1024;
/// Most we answer one request with (macrdp asks for up to 1 MiB).
const MAX_PIECE: u32 = 4 * 1024 * 1024;

/// A file the user picked for the Mac.
#[derive(Clone, Debug)]
pub(crate) struct Upload {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) size: u64,
}

/// The files directly in `dir`.
pub(crate) fn uploads(dir: &Path) -> std::io::Result<Vec<Upload>> {
    let mut list = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_file() {
            list.push(Upload { path: entry.path(), name: entry.file_name().to_string_lossy().into_owned(), size: meta.len() });
        }
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

pub(crate) fn answer(path: Option<&Path>, request: &FileContentsRequest) -> FileContentsResponse<'static> {
    let read = || -> anyhow::Result<FileContentsResponse<'static>> {
        let mut file = File::open(path.context("not offered")?)?;
        if request.flags.contains(FileContentsFlags::SIZE) {
            return Ok(FileContentsResponse::new_size_response(request.stream_id, file.metadata()?.len()));
        }
        file.seek(SeekFrom::Start(request.position))?;
        let mut data = Vec::new();
        file.take(request.requested_size.min(MAX_PIECE).into()).read_to_end(&mut data)?;
        Ok(FileContentsResponse::new_data_response(request.stream_id, data))
    };
    read().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "file for the Mac");
        FileContentsResponse::new_error(request.stream_id)
    })
}

/// Files coming from the Mac, one piece at a time.
#[derive(Debug)]
pub(crate) struct Download {
    dir: PathBuf,
    files: Vec<FileDescriptor>,
    index: usize,
    file: Option<File>,
    position: u64,
    stream: u32,
    total: u64,
    done: u64,
}

pub(crate) enum Step {
    Ask(FileContentsRequest),
    Finished,
    /// An answer to an earlier download.
    NotOurs,
}

impl Download {
    /// `first_stream`: the number of the first request, unused by earlier downloads.
    pub(crate) fn new(dir: PathBuf, files: Vec<FileDescriptor>, first_stream: u32) -> Self {
        let total = files.iter().filter_map(|f| f.file_size).fold(0, u64::saturating_add);
        Self { dir, files, index: 0, file: None, position: 0, stream: first_stream, total, done: 0 }
    }

    pub(crate) fn next_stream(&self) -> u32 {
        self.stream.wrapping_add(1)
    }

    pub(crate) fn percent(&self) -> u32 {
        (self.done.min(self.total) * 100 / self.total.max(1)) as u32
    }

    /// Create what needs no data (folders, empty files) and ask for the next piece.
    pub(crate) fn step(&mut self) -> anyhow::Result<Step> {
        while let Some(f) = self.files.get(self.index) {
            if self.file.is_none() {
                let path = self.dir.join(relative(f)?);
                if f.attributes.is_some_and(|a| a.contains(ClipboardFileAttributes::DIRECTORY)) {
                    std::fs::create_dir_all(&path)?;
                    self.index += 1;
                    continue;
                }
                std::fs::create_dir_all(path.parent().context("no parent")?)?;
                self.file = Some(File::create(&path).with_context(|| f.name.clone())?);
                self.position = 0;
            }
            let left = f.file_size.with_context(|| format!("{}: size unknown", f.name))?.saturating_sub(self.position);
            if left == 0 {
                self.file = None;
                self.index += 1;
                continue;
            }
            return Ok(Step::Ask(FileContentsRequest {
                stream_id: self.stream,
                index: i32::try_from(self.index)?,
                flags: FileContentsFlags::RANGE,
                position: self.position,
                requested_size: left.min(PIECE.into()) as u32,
                data_id: None, // ironrdp fills in the lock it holds
            }));
        }
        Ok(Step::Finished)
    }

    pub(crate) fn piece(&mut self, r: &FileContentsResponse<'_>) -> anyhow::Result<Step> {
        if r.stream_id() != self.stream {
            return Ok(Step::NotOurs);
        }
        if r.is_error() || r.data().is_empty() || r.data().len() > PIECE as usize {
            bail!("the Mac stopped sending");
        }
        self.file.as_mut().context("no file open")?.write_all(r.data())?;
        self.position += r.data().len() as u64;
        self.done += r.data().len() as u64;
        self.stream = self.next_stream();
        self.step()
    }
}

/// Where `f` goes below the download folder. ironrdp cleans the names too; this must not depend on it.
fn relative(f: &FileDescriptor) -> anyhow::Result<PathBuf> {
    let mut path = PathBuf::new();
    for part in f.relative_path.iter().flat_map(|p| p.split('\\')).chain([f.name.as_str()]) {
        if part.is_empty() || part == "." || part == ".." || part.contains(['/', '\\', '\0']) {
            bail!("unsafe file name");
        }
        path.push(part);
    }
    Ok(path)
}

/// Clipboard images come without the header a BMP file starts with. `None` if it isn't the plain
/// 24 or 32-bit kind.
pub(crate) fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(dib.get(i..i + 4)?.try_into().ok()?));
    let header = u32_at(0)?;
    let bits = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    if header != 40 || !matches!(bits, 24 | 32) || u32_at(16)? != 0 {
        return None;
    }
    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&u32::try_from(14 + dib.len()).ok()?.to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&(14 + header).to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mrc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Both directions at once: `answer` plays the Mac.
    #[test]
    fn files_arrive_whole() {
        let (from, to) = (temp("from"), temp("to"));
        let big: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(from.join("a.bin"), &big).unwrap();
        std::fs::write(from.join("b.txt"), b"").unwrap();
        let offered = uploads(&from).unwrap();
        let files = offered
            .iter()
            .map(|u| FileDescriptor::new(u.name.clone()).with_file_size(u.size).with_relative_path("dir"))
            .collect();
        let mut d = Download::new(to.clone(), files, 7);
        let mut step = d.step().unwrap();
        while let Step::Ask(r) = step {
            assert!(matches!(d.piece(&FileContentsResponse::new_error(99)).unwrap(), Step::NotOurs));
            step = d.piece(&answer(Some(&offered[r.index as usize].path), &r)).unwrap();
        }
        assert!(matches!(step, Step::Finished));
        assert_eq!(d.percent(), 100);
        assert_eq!(std::fs::read(to.join("dir/a.bin")).unwrap(), big);
        assert_eq!(std::fs::read(to.join("dir/b.txt")).unwrap(), b"");

        let mut d = Download::new(to.clone(), vec![FileDescriptor::new("x").with_file_size(5)], 1);
        let Step::Ask(r) = d.step().unwrap() else { panic!() };
        assert!(d.piece(&answer(None, &r)).is_err(), "a refused piece fails the download");
        for dir in [from, to] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn names_stay_in_the_folder() {
        assert!(relative(&FileDescriptor::new("a").with_relative_path("b\\c")).is_ok());
        for bad in ["..", ".", "", "a/b", "/etc", "a\\..\\b"] {
            assert!(relative(&FileDescriptor::new(bad)).is_err(), "{bad}");
            assert!(relative(&FileDescriptor::new("ok").with_relative_path(format!("x\\{bad}"))).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_dib_becomes_a_bmp() {
        let mut dib = vec![0; 40 + 4];
        dib[0] = 40;
        dib[14] = 32;
        let bmp = dib_to_bmp(&dib).unwrap();
        assert_eq!((&bmp[..2], bmp[10], bmp.len()), (&b"BM"[..], 54, 58));
        dib[16] = 3;
        assert!(dib_to_bmp(&dib).is_none());
        assert!(dib_to_bmp(&[]).is_none());
    }
}
