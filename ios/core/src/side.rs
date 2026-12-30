//! Sound and the Mac's clipboard: the two static channels beside the picture. Their handlers are
//! owned by ironrdp, so they only queue a [`Side`]; the session loop drains the queue after each PDU.

use std::borrow::Cow;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use ironrdp::cliprdr::backend::CliprdrBackend;
use ironrdp::cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest, FileContentsResponse,
    FormatDataRequest, FormatDataResponse, LockDataId,
};
use ironrdp::rdpsnd::client::RdpsndClientHandler;
use ironrdp::rdpsnd::pdu::{AudioFormat, PitchPdu, VolumePdu, WaveFormat};

/// macrdp announces the clipboard it already had 0.3 s after connecting. Taking that would replace
/// what the user copied on the phone each time the app reconnects.
const CONNECT_ANNOUNCE: Duration = Duration::from_secs(2);

pub(crate) enum Side {
    /// 16-bit little-endian stereo PCM at 44.1 kHz.
    Audio(Vec<u8>),
    /// The channel starts with the client's own (here always empty) format list.
    AnnounceNothing,
    /// The Mac copied text: ask for it.
    FetchText,
    Text(String),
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

#[derive(Debug)]
pub(crate) struct Sound {
    formats: [AudioFormat; 1],
    out: Sender<Side>,
}

impl Sound {
    pub(crate) fn new(out: Sender<Side>) -> Self {
        Self { formats: [pcm_format()], out }
    }
}

impl RdpsndClientHandler for Sound {
    fn get_formats(&self) -> &[AudioFormat] {
        &self.formats
    }
    fn wave(&mut self, _format_no: usize, _ts: u32, data: Cow<'_, [u8]>) {
        let _ = self.out.send(Side::Audio(data.into_owned()));
    }
    fn set_volume(&mut self, _: VolumePdu) {}
    fn set_pitch(&mut self, _: PitchPdu) {}
    fn close(&mut self) {}
}

/// Text from the Mac to the phone only: iOS asks the user before an app reads the clipboard, so the
/// phone's is never offered (the app has "Type Phone Clipboard" for that direction).
#[derive(Debug)]
pub(crate) struct Clipboard {
    out: Sender<Side>,
    ready: Option<Instant>,
}

impl Clipboard {
    pub(crate) fn new(out: Sender<Side>) -> Self {
        Self { out, ready: None }
    }

    fn push(&self, s: Side) {
        let _ = self.out.send(s);
    }
}

ironrdp_core::impl_as_any!(Clipboard);

impl CliprdrBackend for Clipboard {
    fn temporary_directory(&self) -> &str {
        "/tmp"
    }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }
    fn on_ready(&mut self) {
        self.ready = Some(Instant::now());
    }
    fn on_request_format_list(&mut self) {
        self.push(Side::AnnounceNothing);
    }
    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        let settled = self.ready.is_some_and(|t| t.elapsed() >= CONNECT_ANNOUNCE);
        if settled && formats.iter().any(|f| f.id == ClipboardFormatId::CF_UNICODETEXT) {
            self.push(Side::FetchText);
        }
    }
    fn on_format_data_request(&mut self, _: FormatDataRequest) {
        self.push(Side::Refuse);
    }
    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if response.is_error() {
            return;
        }
        match response.to_unicode_string() {
            Ok(text) if !text.is_empty() => self.push(Side::Text(text)),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "clipboard text from the Mac dropped"),
        }
    }
    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}
