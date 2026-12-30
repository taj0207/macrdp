//! Stand-in Mac for testing the app: serves a still test picture and prints every
//! input event it receives, one per line, without touching the real desktop. It also plays a
//! quiet 440 Hz tone, and copies "before" when a client connects and "copied" 3 s later.
//!
//!   cargo run --example fakemac -- <port> <cert.pem> <key.pem>      (login: test / test)

use std::num::{NonZeroU16, NonZeroUsize};
use std::path::Path;
use std::time::Duration;

use ironrdp::cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp::cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest, FileContentsResponse,
    FormatDataRequest, FormatDataResponse, LockDataId, OwnedFormatDataResponse,
};
use ironrdp::pdu::rdp::capability_sets::BitmapCodecs;
use ironrdp::rdpsnd::pdu::AudioFormat;
use ironrdp::rdpsnd::server::{NegotiatedFormat, RdpsndError};
use ironrdp_server::tokio;
use ironrdp_server::tokio::sync::mpsc::UnboundedSender;
use ironrdp_server::{
    BitmapUpdate, Credentials, DesktopSize, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RdpServer,
    CliprdrServerFactory, RdpServerDisplay, RdpServerDisplayUpdates, RdpServerInputHandler, RdpsndServerHandler,
    RdpsndServerMessage, ServerEvent, ServerEventSender, SoundServerFactory, TlsIdentityCtx,
};

const W: u16 = 1512;
const H: u16 = 982;

struct Fake;

impl RdpServerInputHandler for Fake {
    fn keyboard(&mut self, event: KeyboardEvent) {
        println!("{event:?}");
    }
    fn mouse(&mut self, event: MouseEvent) {
        println!("{event:?}");
    }
}

#[async_trait::async_trait]
impl RdpServerDisplay for Fake {
    async fn size(&mut self) -> DesktopSize {
        DesktopSize { width: W, height: H }
    }
    async fn updates(&mut self) -> anyhow::Result<Box<dyn RdpServerDisplayUpdates>> {
        println!("client connected");
        Ok(Box::new(Updates(false)))
    }
}

struct Updates(bool);

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    async fn next_update(&mut self) -> anyhow::Result<Option<DisplayUpdate>> {
        if std::mem::replace(&mut self.0, true) {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let stride = NonZeroUsize::new(usize::from(W) * 4).unwrap();
        let data: Vec<u8> = (0..H).flat_map(|y| (0..W).flat_map(move |x| pixel(x, y))).collect();
        Ok(Some(DisplayUpdate::Bitmap(BitmapUpdate {
            x: 0,
            y: 0,
            width: NonZeroU16::new(W).unwrap(),
            height: NonZeroU16::new(H).unwrap(),
            format: PixelFormat::BgrA32,
            data: data.into(),
            stride,
        })))
    }
}

/// A light menu bar, a dock and a 100 px checkerboard, so position and zoom are visible.
fn pixel(x: u16, y: u16) -> [u8; 4] {
    if y < 30 {
        [235, 235, 235, 255]
    } else if y > H - 70 && (400..W - 400).contains(&x) {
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
}

impl Side {
    fn send(&self, e: ServerEvent) {
        let _ = self.events.as_ref().expect("set by the server").send(e);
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
    fn start(&mut self, _: &NegotiatedFormat) -> Result<(), Box<dyn RdpsndError>> {
        let me = self.clone();
        self.tone = Some(std::sync::Arc::new(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            for n in 0u32.. {
                tick.tick().await;
                let wave = (n * 882..(n + 1) * 882)
                    .flat_map(|i| {
                        let v = (f64::from(i) * 440.0 * std::f64::consts::TAU / 44_100.0).sin() * 1000.0;
                        let [a, b] = (v as i16).to_le_bytes();
                        [a, b, a, b]
                    })
                    .collect();
                me.send(ServerEvent::Rdpsnd(RdpsndServerMessage::Wave(wave, n * 20)));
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
        ClipboardGeneralCapabilityFlags::empty()
    }
    fn on_ready(&mut self) {
        let me = self.clone();
        tokio::spawn(async move {
            for (text, wait) in [("before", 300), ("copied", 3000)] {
                tokio::time::sleep(Duration::from_millis(wait)).await;
                *me.text.lock().unwrap() = text;
                let formats = vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)];
                me.send(ServerEvent::Clipboard(ClipboardMessage::SendInitiateCopy(formats)));
            }
        });
    }
    fn on_request_format_list(&mut self) {}
    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        println!("client offered {} clipboard formats", formats.len());
    }
    fn on_format_data_request(&mut self, _: FormatDataRequest) {
        let text = *self.text.lock().unwrap();
        println!("clipboard fetched: {text}");
        let data = OwnedFormatDataResponse::new_unicode_string(text);
        self.send(ServerEvent::Clipboard(ClipboardMessage::SendFormatData(data)));
    }
    fn on_format_data_response(&mut self, _: FormatDataResponse<'_>) {}
    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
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
    let side = Side { formats: vec![macrdp_mobile_core::pcm_format()], ..Side::default() };
    let mut server = RdpServer::builder()
        .with_addr(([127, 0, 0, 1], a[1].parse::<u16>()?))
        .with_hybrid(acceptor, tls.pub_key)
        .with_input_handler(Fake)
        .with_display_handler(Fake)
        .with_bitmap_codecs(BitmapCodecs(Vec::new())) // plain bitmaps: the app has no bitmap codecs
        .with_sound_factory(Some(Box::new(side.clone())))
        .with_cliprdr_factory(Some(Box::new(side)))
        .build();
    server.set_credentials(Some(Credentials { username: "test".into(), password: "test".into(), domain: None }));
    server.run().await
}
