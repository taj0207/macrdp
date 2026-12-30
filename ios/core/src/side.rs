//! Sound and the Mac's clipboard: the two static channels beside the picture. Their handlers are
//! owned by ironrdp, so they only queue a [`Side`]; the session loop drains the queue after each PDU.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use ironrdp::cliprdr::backend::CliprdrBackend;
use ironrdp::cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest, FileContentsResponse,
    FileDescriptor, FormatDataRequest, FormatDataResponse, LockDataId,
};
use ironrdp::pdu::gcc::ChannelName;
use ironrdp::pdu::PduResult;
use ironrdp::rdpsnd::client::{Rdpsnd, RdpsndClientHandler};
use ironrdp::rdpsnd::pdu::{AudioFormat, PitchPdu, ServerAudioOutputPdu, VolumePdu, WaveFormat};
use ironrdp::svc::{SvcClientProcessor, SvcMessage, SvcProcessor};
use ironrdp_core::{Decode as _, ReadCursor};

use crate::Offer;
use crate::files::{Download, Upload, dib_to_bmp};

/// macrdp announces the clipboard it already had 0.3 s after connecting. Taking that would replace
/// what the user copied on the phone each time the app reconnects.
const CONNECT_ANNOUNCE: Duration = Duration::from_secs(2);

pub(crate) enum Side {
    /// 44.1 kHz stereo: one AAC-LC access unit, or 16-bit little-endian PCM.
    Audio { aac: bool, data: Vec<u8> },
    /// The channel starts with the client's own (here always empty) format list.
    AnnounceNothing,
    /// The Mac copied something small enough to take at once: text, or the names of files.
    Fetch(ClipboardFormatId),
    Text(String),
    /// An image as a BMP file.
    Image(Vec<u8>),
    /// What the user can fetch now; `None` once the Mac copied something else.
    Offer(Option<Offer>),
    /// The Mac refused the image it offered.
    ImageFailed,
    /// Files we offered are being pasted on the Mac.
    Serve(FileContentsRequest),
    /// The next piece of a file from the Mac.
    Piece(FileContentsResponse<'static>),
    /// The Mac asked for clipboard data we never offered.
    Refuse,
}

/// The one format macrdp always offers (`pcm_format` in the server's `src/audio.rs`).
pub fn pcm_format() -> AudioFormat {
    AudioFormat {
        format: WaveFormat::PCM,
        n_channels: 2,
        n_samples_per_sec: 44_100,
        n_avg_bytes_per_sec: 44_100 * 4,
        n_block_align: 4,
        bits_per_sample: 16,
        data: None,
    }
}

/// The sound channel. ironrdp doesn't say in which of several offered formats a piece came, so accept
/// exactly one: AAC (a tenth of the data) if the Mac has it switched on, else PCM.
#[derive(Debug)]
pub(crate) struct SoundChannel {
    out: Sender<Side>,
    inner: Rdpsnd,
}

ironrdp_core::impl_as_any!(SoundChannel);

impl SoundChannel {
    pub(crate) fn new(out: Sender<Side>) -> Self {
        let inner = Self::accepting(pcm_format(), &out);
        Self { out, inner }
    }

    fn accepting(format: AudioFormat, out: &Sender<Side>) -> Rdpsnd {
        Rdpsnd::new(Box::new(Sound { formats: [format], out: out.clone() }))
    }
}

/// `offered`'s AAC entry whatever its bitrate, if it is the kind macrdp encodes.
fn choose_format(offered: &[AudioFormat]) -> AudioFormat {
    let pcm = pcm_format();
    let aac = offered.iter().find(|f| {
        f.format == WaveFormat::AAC_MS && f.n_channels == pcm.n_channels && f.n_samples_per_sec == pcm.n_samples_per_sec
    });
    aac.cloned().unwrap_or(pcm)
}

impl SvcProcessor for SoundChannel {
    fn channel_name(&self) -> ChannelName {
        Rdpsnd::NAME
    }

    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        const SNDC_FORMATS: u8 = 7;
        if payload.first() == Some(&SNDC_FORMATS)
            && let Ok(ServerAudioOutputPdu::AudioFormat(offer)) = ServerAudioOutputPdu::decode(&mut ReadCursor::new(payload))
        {
            self.inner = Self::accepting(choose_format(&offer.formats), &self.out);
        }
        self.inner.process(payload)
    }
}

impl SvcClientProcessor for SoundChannel {}

#[derive(Debug)]
struct Sound {
    formats: [AudioFormat; 1],
    out: Sender<Side>,
}

impl RdpsndClientHandler for Sound {
    fn get_formats(&self) -> &[AudioFormat] {
        &self.formats
    }
    fn wave(&mut self, _format_no: usize, _ts: u32, data: Cow<'_, [u8]>) {
        let _ = self.out.send(Side::Audio { aac: self.formats[0].format == WaveFormat::AAC_MS, data: data.into_owned() });
    }
    fn set_volume(&mut self, _: VolumePdu) {}
    fn set_pitch(&mut self, _: PitchPdu) {}
    fn close(&mut self) {}
}

/// Text the Mac copies comes over at once. Images and files are only offered, because of their size:
/// the user fetches them. The other way, the user picks files to offer to the Mac; the phone's own
/// clipboard is never offered, since iOS asks the user before an app reads it.
#[derive(Debug)]
pub(crate) struct Clipboard {
    out: Sender<Side>,
    ready: Option<Instant>,
    /// What was asked for, oldest first: answers don't name their format.
    asked: VecDeque<ClipboardFormatId>,
    pub(crate) files: Vec<FileDescriptor>,
    pub(crate) download: Option<Download>,
    /// Files offered to the Mac, and what they were when it locked them (a paste in progress).
    pub(crate) upload: Vec<Upload>,
    locked: HashMap<u32, Vec<Upload>>,
}

impl Clipboard {
    pub(crate) fn new(out: Sender<Side>) -> Self {
        Self {
            out,
            ready: None,
            asked: VecDeque::new(),
            files: Vec::new(),
            download: None,
            upload: Vec::new(),
            locked: HashMap::new(),
        }
    }

    fn push(&self, s: Side) {
        let _ = self.out.send(s);
    }

    pub(crate) fn fetch(&mut self, format: ClipboardFormatId) {
        self.asked.push_back(format);
        self.push(Side::Fetch(format));
    }

    /// The offered file that `request` is about.
    pub(crate) fn requested_file(&self, request: &FileContentsRequest) -> Option<PathBuf> {
        let list = request.data_id.and_then(|id| self.locked.get(&id)).unwrap_or(&self.upload);
        Some(list.get(usize::try_from(request.index).ok()?)?.path.clone())
    }
}

ironrdp_core::impl_as_any!(Clipboard);

impl CliprdrBackend for Clipboard {
    fn temporary_directory(&self) -> &str {
        "/tmp"
    }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED | ClipboardGeneralCapabilityFlags::CAN_LOCK_CLIPDATA
    }
    fn on_ready(&mut self) {
        self.ready = Some(Instant::now());
    }
    fn on_request_format_list(&mut self) {
        self.push(Side::AnnounceNothing);
    }
    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        if self.ready.is_none_or(|t| t.elapsed() < CONNECT_ANNOUNCE) {
            return;
        }
        self.files.clear();
        let has = |id| formats.iter().any(|f| f.id == id);
        let files = formats.iter().find(|f| f.name.as_ref().is_some_and(|n| n.value() == "FileGroupDescriptorW"));
        let mut offer = None;
        if let Some(files) = files {
            self.fetch(files.id); // answered in on_remote_file_list
        } else if has(ClipboardFormatId::CF_UNICODETEXT) {
            self.fetch(ClipboardFormatId::CF_UNICODETEXT);
        } else if has(ClipboardFormatId::CF_DIB) {
            offer = Some(Offer::Image);
        }
        self.push(Side::Offer(offer));
    }
    fn on_remote_file_list(&mut self, files: &[FileDescriptor], _: Option<u32>) {
        self.asked.pop_front();
        if files.is_empty() {
            return;
        }
        self.files = files.to_vec();
        self.push(Side::Offer(Some(Offer::Files {
            count: files.iter().filter(|f| f.relative_path.is_none()).count().max(1),
            bytes: files.iter().filter_map(|f| f.file_size).fold(0, u64::saturating_add),
        })));
    }
    fn on_format_data_request(&mut self, _: FormatDataRequest) {
        self.push(Side::Refuse);
    }
    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        let image = self.asked.pop_front() == Some(ClipboardFormatId::CF_DIB);
        if image {
            let bmp = if response.is_error() { None } else { dib_to_bmp(response.data()) };
            return self.push(bmp.map_or(Side::ImageFailed, Side::Image));
        }
        if response.is_error() {
            return;
        }
        match response.to_unicode_string() {
            Ok(text) if !text.is_empty() => self.push(Side::Text(text)),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "clipboard text from the Mac dropped"),
        }
    }
    fn on_file_contents_request(&mut self, request: FileContentsRequest) {
        self.push(Side::Serve(request));
    }
    fn on_file_contents_response(&mut self, response: FileContentsResponse<'_>) {
        let id = response.stream_id();
        self.push(Side::Piece(if response.is_error() {
            FileContentsResponse::new_error(id)
        } else {
            FileContentsResponse::new_data_response(id, response.data().to_vec())
        }));
    }
    fn on_lock(&mut self, id: LockDataId) {
        self.locked.insert(id.0, self.upload.clone());
    }
    fn on_unlock(&mut self, id: LockDataId) {
        self.locked.remove(&id.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aac_is_taken_at_any_bitrate_and_pcm_otherwise() {
        let aac = AudioFormat { format: WaveFormat::AAC_MS, n_avg_bytes_per_sec: 96_000 / 8, ..pcm_format() };
        assert_eq!(choose_format(&[aac.clone(), pcm_format()]), aac);
        assert_eq!(choose_format(&[pcm_format()]), pcm_format());
        let mono = AudioFormat { n_channels: 1, ..aac };
        assert_eq!(choose_format(&[mono, pcm_format()]), pcm_format());
    }
}
