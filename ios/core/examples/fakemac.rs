//! Stand-in Mac for testing the app: serves a still test picture (through EGFX, as the real server
//! does, or as plain bitmaps with BITMAPS=1) with the Mac's pointer, and prints every
//! input event it receives, one per line, without touching the real desktop. It also plays a
//! quiet 440 Hz tone (as AAC, encoded by the real server's code), and copies "before" when a client
//! connects and "copied" 3 s later. Typing 7 copies an image, 8 copies files, 9 changes the desktop size.
//! Files the client offers are fetched and their size and content checksum printed.
//!
//!   cargo run --example fakemac -- <port> <cert.pem> <key.pem>      (login: test / test)

use std::num::{NonZeroU16, NonZeroUsize};
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicU16, Ordering::Relaxed};
use std::time::Duration;

use ironrdp::dvc::encode_dvc_messages;
use ironrdp::svc::ChannelFlags;
use ironrdp_egfx::pdu::{CapabilitiesAdvertisePdu, CapabilitySet};
use ironrdp_egfx::server::GraphicsPipelineHandler;
use ironrdp::cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp::cliprdr::pdu::{
    ClipboardFileAttributes, ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsFlags,
    FileContentsRequest, FileContentsResponse, FileDescriptor, FormatDataRequest, FormatDataResponse, LockDataId, OwnedFormatDataResponse,
};
use ironrdp::pdu::rdp::capability_sets::BitmapCodecs;
use ironrdp::rdpsnd::pdu::{AudioFormat, WaveFormat};
use ironrdp::rdpsnd::server::{NegotiatedFormat, RdpsndError};
use tokio::sync::mpsc::UnboundedSender;
use ironrdp_server::{
    BitmapUpdate, Credentials, DesktopSize, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RdpServer,
    CliprdrServerFactory, DisplayContext, EgfxServerMessage, GfxContext, GfxServerFactory, GfxServerHandle, RGBAPointer, ServerResult, RdpServerDisplay, RdpServerDisplayUpdates, RdpServerInputHandler, RdpsndServerHandler,
    RdpsndServerMessage, ServerEvent, ServerEventSender, SoundServerFactory, TlsIdentityCtx,
};

#[path = "../../../src/aac.rs"]
#[allow(dead_code)]
mod aac;

const W: u16 = 1512;
/// Typing 9 changes it.
static H: AtomicU16 = AtomicU16::new(982);
/// The last command typed by the client, for the clipboard.
static COMMAND: AtomicU8 = AtomicU8::new(0);

/// What typing 8 copies: a folder with a file bigger than one piece, and an empty file.
fn big_file() -> Vec<u8> {
    (0..700_000u32).map(|i| (i % 251) as u8).collect()
}

fn checksum(data: &[u8]) -> u32 {
    data.iter().fold(0, |sum, &b| sum.wrapping_mul(31).wrapping_add(b.into()))
}

/// 2 by 2, in the layout the real server sends: top-down BGRA.
fn image() -> Vec<u8> {
    let mut dib = Vec::new();
    for v in [40i32, 2, -2, 1 | 32 << 16, 0, 16, 0, 0, 0, 0] {
        dib.extend_from_slice(&v.to_le_bytes());
    }
    for pixel in [[0, 0, 255, 255], [0, 255, 0, 255], [255, 0, 0, 255], [255, 255, 255, 255u8]] {
        dib.extend_from_slice(&pixel);
    }
    dib
}

struct Fake;

impl RdpServerInputHandler for Fake {
    fn keyboard(&mut self, event: KeyboardEvent) {
        println!("{event:?}");
        if let KeyboardEvent::UnicodePressed(c @ 0x37..=0x39) = event {
            COMMAND.store(c as u8, Relaxed);
        }
    }
    fn mouse(&mut self, event: MouseEvent) {
        println!("{event:?}");
    }
}

#[async_trait::async_trait]
impl RdpServerDisplay for Fake {
    async fn size(&mut self) -> DesktopSize {
        DesktopSize { width: W, height: H.load(Relaxed) }
    }
    async fn updates(&mut self, ctx: DisplayContext) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        let resized = COMMAND.compare_exchange(b'9', 0, Relaxed, Relaxed).is_ok();
        println!("{}", if resized { "client took the new size" } else { "client connected" });
        Ok(Box::new(Updates { step: 0, gfx: ctx.gfx_handle }))
    }
}

struct Updates {
    step: u32,
    gfx: Option<GfxServerHandle>,
}

/// The whole picture as one EGFX frame, sent only once: whatever the app paints over it stays visible.
fn send_through_egfx(gfx: &GfxServerHandle, picture: &[u8], h: u16) {
    let mut gfx = gfx.lock().unwrap();
    gfx.resize(W, h);
    let surface = gfx.create_surface(W, h).expect("EGFX surface");
    gfx.map_surface_to_output(surface, 0, 0);
    gfx.send_uncompressed_frame(surface, picture, W, h, 0).expect("EGFX frame");
    let channel = gfx.channel_id().expect("EGFX channel");
    let messages = encode_dvc_messages(channel, gfx.drain_output(), ChannelFlags::SHOW_PROTOCOL).expect("EGFX messages");
    let events = EVENTS.lock().unwrap();
    let _ = events.as_ref().expect("set by the server").send(ServerEvent::Egfx(EgfxServerMessage::SendMessages { messages }));
    println!("picture sent through EGFX");
}

static EVENTS: std::sync::Mutex<Option<UnboundedSender<ServerEvent>>> = std::sync::Mutex::new(None);

struct Gfx;

impl ServerEventSender for Gfx {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        *EVENTS.lock().unwrap() = Some(sender);
    }
}

impl GfxServerFactory for Gfx {
    fn build_gfx_handler(&self, _: GfxContext) -> Box<dyn GraphicsPipelineHandler> {
        Box::new(Gfx)
    }
}

impl GraphicsPipelineHandler for Gfx {
    fn capabilities_advertise(&mut self, _: &CapabilitiesAdvertisePdu) {}
    fn on_ready(&mut self, _: &CapabilitySet) {}
}

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        // The server drops this future whenever something else happens (sound: every 20 ms), so a
        // step counts only once it is done, and no wait is longer than a few milliseconds.
        if self.step == 0 {
            self.step = 1;
            // A white square, unlike the arrow the app draws itself.
            return Ok(Some(DisplayUpdate::RGBAPointer(RGBAPointer { cache_index: 0, width: 32, height: 32, hot_x: 0, hot_y: 0, data: vec![255; 32 * 32 * 4] })));
        }
        if self.step == 2 {
            while COMMAND.load(Relaxed) != b'9' {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            H.store(700, Relaxed);
            return Ok(Some(DisplayUpdate::Resize(DesktopSize { width: W, height: 700 })));
        }
        if let Some(gfx) = &self.gfx {
            while !gfx.lock().unwrap().is_ready() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        let h = H.load(Relaxed);
        let stride = NonZeroUsize::new(usize::from(W) * 4).unwrap();
        let data: Vec<u8> = (0..h).flat_map(|y| (0..W).flat_map(move |x| pixel(x, y, h))).collect();
        if let Some(gfx) = &self.gfx {
            send_through_egfx(gfx, &data, h);
            self.step = 2;
            return self.next_update().await;
        }
        self.step = 2;
        Ok(Some(DisplayUpdate::Bitmap(BitmapUpdate {
            x: 0,
            y: 0,
            width: NonZeroU16::new(W).unwrap(),
            height: NonZeroU16::new(h).unwrap(),
            format: PixelFormat::BgrA32,
            data: data.into(),
            stride,
        })))
    }
}

/// A light menu bar, a dock and a 100 px checkerboard, so position and zoom are visible.
fn pixel(x: u16, y: u16, h: u16) -> [u8; 4] {
    if y < 30 {
        [235, 235, 235, 255]
    } else if y > h - 70 && (400..W - 400).contains(&x) {
        [200, 160, 90, 255]
    } else if (x / 100 + y / 100) % 2 == 0 {
        [110, 70, 40, 255]
    } else {
        [150, (x / 7) as u8, (y / 5) as u8, 255]
    }
}

/// Factory and per-connection backend in one, for both sound and clipboard.
#[derive(Clone, Debug, Default)]
struct Side {
    events: Option<UnboundedSender<ServerEvent>>,
    formats: Vec<AudioFormat>,
    text: std::sync::Arc<std::sync::Mutex<&'static str>>,
    tone: Option<std::sync::Arc<tokio::task::JoinHandle<()>>>,
    /// Files from the client: name, size, and what arrived of the current one.
    incoming: Vec<(String, u64)>,
    data: Vec<u8>,
    incoming_index: usize,
}

impl Side {
    fn send(&self, e: ServerEvent) {
        let _ = self.events.as_ref().expect("set by the server").send(e);
    }
    fn clip(&self, m: ClipboardMessage) {
        self.send(ServerEvent::Clipboard(m));
    }
    /// Ask for the rest of the first file in `incoming`, or finish it and go on.
    fn next_piece(&mut self) {
        while let Some((name, size)) = self.incoming.first() {
            let left = size - self.data.len() as u64;
            if left > 0 {
                return self.clip(ClipboardMessage::SendFileContentsRequest(FileContentsRequest {
                    stream_id: 1,
                    index: self.incoming_index as i32,
                    flags: FileContentsFlags::RANGE,
                    position: self.data.len() as u64,
                    requested_size: left.min(1 << 20) as u32,
                    data_id: None,
                }));
            }
            println!("client file: {name} {} bytes checksum {}", self.data.len(), checksum(&self.data));
            self.data.clear();
            self.incoming.remove(0);
            self.incoming_index += 1;
        }
    }
}

impl ServerEventSender for Side {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        self.events = Some(sender);
    }
}

impl SoundServerFactory for Side {
    fn build_backend(&self) -> Box<dyn RdpsndServerHandler> {
        Box::new(self.clone())
    }
}

impl RdpsndServerHandler for Side {
    fn get_formats(&self) -> &[AudioFormat] {
        &self.formats
    }
    fn choose_format<'a>(&mut self, common: &'a [NegotiatedFormat]) -> Option<&'a NegotiatedFormat> {
        common.first()
    }
    fn start(&mut self, format: &NegotiatedFormat) -> Result<(), Box<dyn RdpsndError>> {
        let me = self.clone();
        let aac = format.format().format == WaveFormat::AAC_MS;
        println!("sound: {}", if aac { "AAC" } else { "PCM" });
        self.tone = Some(std::sync::Arc::new(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
            let (packets_tx, mut packets) = tokio::sync::mpsc::unbounded_channel();
            // The encoder can't move between threads.
            std::thread::spawn(move || {
                let mut encoder = aac::AacEncoder::new(44_100, 2, 128_000).expect("AAC encoder");
                for pcm in rx {
                    for p in encoder.encode(&pcm).expect("encode") {
                        let _ = packets_tx.send(p);
                    }
                }
            });
            for n in 0u32.. {
                tick.tick().await;
                let wave = (n * 882..(n + 1) * 882)
                    .flat_map(|i| {
                        let v = (f64::from(i) * 440.0 * std::f64::consts::TAU / 44_100.0).sin() * 1000.0;
                        let [a, b] = (v as i16).to_le_bytes();
                        [a, b, a, b]
                    })
                    .collect::<Vec<u8>>();
                if aac {
                    let _ = tx.send(wave);
                    while let Ok(p) = packets.try_recv() {
                        me.send(ServerEvent::Rdpsnd(RdpsndServerMessage::Wave(p, n * 20)));
                    }
                } else {
                    me.send(ServerEvent::Rdpsnd(RdpsndServerMessage::Wave(wave, n * 20)));
                }
            }
        })));
        Ok(())
    }
    fn stop(&mut self) {
        if let Some(t) = self.tone.take() {
            t.abort();
        }
    }
}

impl CliprdrBackendFactory for Side {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(self.clone())
    }
}

impl CliprdrServerFactory for Side {}

ironrdp_core::impl_as_any!(Side);

impl CliprdrBackend for Side {
    fn temporary_directory(&self) -> &str {
        "/tmp"
    }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED | ClipboardGeneralCapabilityFlags::CAN_LOCK_CLIPDATA
    }
    fn on_ready(&mut self) {
        let me = self.clone();
        tokio::spawn(async move {
            for (text, wait) in [("before", 300), ("copied", 3000)] {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                *me.text.lock().unwrap() = text;
                let formats = vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)];
                me.clip(ClipboardMessage::SendInitiateCopy(formats));
            }
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                if me.events.as_ref().is_none_or(UnboundedSender::is_closed) {
                    return;
                }
                if COMMAND.compare_exchange(b'7', 0, Relaxed, Relaxed).is_ok() {
                    me.clip(ClipboardMessage::SendInitiateCopy(vec![ClipboardFormat::new(ClipboardFormatId::CF_DIB)]));
                } else if COMMAND.compare_exchange(b'8', 0, Relaxed, Relaxed).is_ok() {
                    me.clip(ClipboardMessage::SendInitiateFileCopy(vec![
                        FileDescriptor::new("folder").with_attributes(ClipboardFileAttributes::DIRECTORY),
                        FileDescriptor::new("big.bin").with_relative_path("folder").with_file_size(big_file().len() as u64),
                        FileDescriptor::new("empty.txt").with_file_size(0),
                    ]));
                }
            }
        });
    }
    fn on_request_format_list(&mut self) {}
    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        println!("client offered {} clipboard formats", formats.len());
        if let Some(f) = formats.iter().find(|f| f.name.as_ref().is_some_and(|n| n.value() == "FileGroupDescriptorW")) {
            self.clip(ClipboardMessage::SendInitiatePaste(f.id));
        }
    }
    fn on_remote_file_list(&mut self, files: &[FileDescriptor], _: Option<u32>) {
        self.incoming = files.iter().map(|f| (f.name.clone(), f.file_size.unwrap_or(0))).collect();
        self.incoming_index = 0;
        self.data.clear();
        self.next_piece();
    }
    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        if request.format == ClipboardFormatId::CF_DIB {
            println!("image fetched");
            return self.clip(ClipboardMessage::SendFormatData(OwnedFormatDataResponse::new_data(image())));
        }
        let text = *self.text.lock().unwrap();
        println!("clipboard fetched: {text}");
        let data = OwnedFormatDataResponse::new_unicode_string(text);
        self.clip(ClipboardMessage::SendFormatData(data));
    }
    fn on_format_data_response(&mut self, _: FormatDataResponse<'_>) {}
    fn on_file_contents_request(&mut self, r: FileContentsRequest) {
        let data = big_file();
        let from = (r.position as usize).min(data.len());
        let to = (from + r.requested_size as usize).min(data.len());
        if to == data.len() {
            println!("files fetched to the end");
        }
        self.clip(ClipboardMessage::SendFileContentsResponse(FileContentsResponse::new_data_response(r.stream_id, data[from..to].to_vec())));
    }
    fn on_file_contents_response(&mut self, r: FileContentsResponse<'_>) {
        if r.is_error() {
            println!("client refused a file");
            return;
        }
        self.data.extend_from_slice(r.data());
        self.next_piece();
    }
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    #[allow(deprecated)] // no post-quantum KX in ring; irrelevant for a loopback test
    rustls::crypto::ring::default_provider().install_default().expect("first provider");
    let a: Vec<String> = std::env::args().collect();
    let tls = TlsIdentityCtx::init_from_paths(Path::new(&a[2]), Path::new(&a[3]))?;
    let acceptor = tls.make_acceptor()?;
    let pcm = macrdp_mobile_core::pcm_format();
    // As `aac_format` in the server's src/audio.rs.
    let aac = AudioFormat { format: WaveFormat::AAC_MS, n_avg_bytes_per_sec: 128_000 / 8, ..pcm.clone() };
    let formats = if std::env::var_os("PCM").is_some() { vec![pcm] } else { vec![aac, pcm] };
    let side = Side { formats, ..Side::default() };
    let mut server = RdpServer::builder()
        .with_addr(([127, 0, 0, 1], a[1].parse::<u16>()?))
        .with_hybrid(acceptor, tls.pub_key)
        .with_input_handler(Fake)
        .with_display_handler(Fake)
        .with_bitmap_codecs(BitmapCodecs(Vec::new())) // plain bitmaps: the app has no bitmap codecs
        .with_gfx_factory(std::env::var_os("BITMAPS").is_none().then(|| Box::new(Gfx) as Box<dyn GfxServerFactory>))
        .with_sound_factory(Some(Box::new(side.clone())))
        .with_cliprdr_factory(Some(Box::new(side)))
        .build();
    server.set_credentials(Some(Credentials { username: "test".into(), password: "test".into(), domain: None }));
    Ok(server.run().await?)
}
