//! RDP client core for the macrdp iOS app.
//!
//! One blocking session thread per connection: it owns the TLS stream, the
//! ironrdp `ActiveStage` and the EGFX channel, keeps the latest desktop picture in
//! a shared RGBA [`Frame`], and polls an input queue between reads. The UI (Swift,
//! via `ffi.rs`) only copies frames out and pushes input in.

use std::io::Write as _;
use std::net::{TcpStream, ToSocketAddrs as _};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use ironrdp::cliprdr::{CliprdrClient, CliprdrSvcMessages};
use ironrdp::cliprdr::pdu::{ClipboardFormatId, FileDescriptor, OwnedFormatDataResponse};
use ironrdp::connector::connection_activation::{ConnectionActivationFactory, ConnectionActivationState};
use ironrdp::connector::{self, ConnectionResult, Credentials, Sequence as _};
use ironrdp::dvc::{DrdynvcClient, DvcClientProcessor, DvcMessage, DvcProcessor};
use ironrdp::input::{Database, MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp::pdu::PduResult;
use ironrdp::pdu::gcc::{ConnectionType, KeyboardType, RdpVersion};
use ironrdp::pdu::rdp::capability_sets::{MajorPlatformType, RailSupportLevel};
use ironrdp::pdu::rdp::client_info::{PerformanceFlags, TimezoneInfo};
use ironrdp::session::image::DecodedImage;
use ironrdp::session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};
use ironrdp_egfx::client::{GraphicsPipelineClient, GraphicsPipelineHandler};
use ironrdp_egfx::pdu::{CapabilitiesV8Flags, CapabilitiesV81Flags, CapabilitySet};

#[cfg(any(target_os = "ios", target_os = "macos"))]
mod vt;
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub mod ffi;
mod files;
mod side;
pub use side::pcm_format;
use files::{Download, Step};
use side::{Clipboard, Side};

pub struct Config {
    /// Addresses of the one Mac, preferred first. The first that answers as that Mac is used.
    pub hosts: Vec<String>,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// Desktop size to ask for. macrdp serves the size the client requests.
    pub width: u16,
    pub height: u16,
    /// Fingerprint of the Mac's key from an earlier login ([`Event::Connected`]). A server with
    /// another key is refused before anything about the account is sent. `None` = not known yet.
    pub known_key: Option<String>,
}

pub enum Event {
    /// Logged in. `key`: the server's fingerprint, to remember for next time.
    Connected { width: u16, height: u16, key: String },
    /// The shared frame changed; copy it out with [`Session::copy_frame`].
    Frame,
    /// A piece of the Mac's sound, 44.1 kHz stereo: one AAC-LC access unit, or [`pcm_format`].
    Audio { aac: bool, data: Vec<u8> },
    /// Text was copied on the Mac.
    Clipboard(String),
    /// Something larger was copied on the Mac, for [`Input::Fetch`]. `None`: no longer there.
    Offer(Option<Offer>),
    /// The fetched image, as a BMP file.
    Image(Vec<u8>),
    /// How far the files are.
    Files(Transfer),
    /// `retry`: the link broke (server restart, network change), so connecting again makes
    /// sense. False after a login failure or an orderly end such as another client taking over.
    Disconnected { reason: String, retry: bool },
    /// Ended like `Disconnected`: the server's key is not `known_key`. Holds the new fingerprint.
    KeyChanged(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Image,
    /// `count`: files and folders the user selected; `bytes`: everything in them.
    Files { count: usize, bytes: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Percent(u32),
    Done,
    /// Also for an image.
    Failed,
}

/// The server is not the one we know.
#[derive(Debug)]
struct WrongKey(String);

impl std::fmt::Display for WrongKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the server's key changed")
    }
}

impl std::error::Error for WrongKey {}

fn check_key(found: &[u8], known: Option<&str>) -> Result<String, WrongKey> {
    use sha2::Digest as _;
    let found: String = sha2::Sha256::digest(found).iter().map(|b| format!("{b:02x}")).collect();
    if known.is_some_and(|k| k != found) { Err(WrongKey(found)) } else { Ok(found) }
}

/// Marks errors from the login phase, which must not be retried automatically.
#[derive(Debug)]
struct LoginFailed;

impl std::fmt::Display for LoginFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("login (check user name and password)")
    }
}

pub enum Input {
    MouseMove { x: u16, y: u16 },
    MouseButton { button: MouseButton, down: bool },
    /// Positive = away from the user (scroll up), in wheel units (120 = one notch).
    Wheel { vertical: bool, units: i16 },
    /// PC/AT set-1 scancode; `0xE0xx` marks an extended key.
    Key { scancode: u16, down: bool },
    Unicode { ch: char, down: bool },
    /// Get what the Mac [`Offer`]ed; files go into this folder.
    Fetch(PathBuf),
    /// Put the files in this folder on the Mac's clipboard. They must stay there while it may paste them.
    Send(PathBuf),
    Close,
}

#[derive(Default)]
pub struct Frame {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
    pub seq: u64,
}

impl Frame {
    fn resize(&mut self, width: u16, height: u16) {
        self.width = width;
        self.height = height;
        self.rgba = vec![0; usize::from(width) * usize::from(height) * 4];
        self.seq += 1;
    }

    /// Copy a `w`×`h` RGBA block (rows of `src_stride` bytes) to (`x`,`y`), clipped.
    fn blit(&mut self, x: u16, y: u16, w: u16, h: u16, src: &[u8], src_stride: usize) {
        let (fw, fh) = (usize::from(self.width), usize::from(self.height));
        let (x, y) = (usize::from(x), usize::from(y));
        if x >= fw || y >= fh {
            return;
        }
        let w = usize::from(w).min(fw - x);
        let h = usize::from(h).min(fh - y);
        for row in 0..h {
            let Some(s) = src.get(row * src_stride..row * src_stride + w * 4) else { return };
            let d = ((y + row) * fw + x) * 4;
            self.rgba[d..d + w * 4].copy_from_slice(s);
        }
        self.seq += 1;
    }
}

fn should_retry(e: &anyhow::Error) -> bool {
    e.downcast_ref::<LoginFailed>().is_none()
}

pub type EventFn = Box<dyn Fn(Event) + Send + 'static>;

pub struct Session {
    input: Sender<Input>,
    frame: Arc<Mutex<Frame>>,
}

impl Session {
    pub fn start(config: Config, on_event: EventFn) -> Self {
        let (input, rx) = channel();
        let frame = Arc::new(Mutex::new(Frame::default()));
        let shared = Arc::clone(&frame);
        std::thread::Builder::new()
            .name("rdp-session".into())
            .spawn(move || {
                on_event(match run(config, rx, shared, &on_event) {
                    Ok(reason) => Event::Disconnected { reason, retry: false },
                    Err(e) => match e.downcast::<WrongKey>() {
                        Ok(WrongKey(found)) => Event::KeyChanged(found),
                        Err(e) => Event::Disconnected { reason: format!("{e:#}"), retry: should_retry(&e) },
                    },
                });
            })
            .expect("spawn rdp-session thread");
        Self { input, frame }
    }

    pub fn send(&self, input: Input) {
        let _ = self.input.send(input);
    }

    /// Run `f` on the current frame (RGBA, `width*height*4`), under the frame lock.
    pub fn with_frame<R>(&self, f: impl FnOnce(&Frame) -> R) -> R {
        f(&self.frame.lock().unwrap())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.input.send(Input::Close);
    }
}

// ---------------------------------------------------------------------------
// EGFX: wrap the ironrdp client so we can drain its composited output after
// every PDU (ActiveStage only hands out `&` access to a DVC once it is attached).
// ---------------------------------------------------------------------------

struct ResetHandler(Arc<Mutex<Frame>>);

/// Tells macrdp this app also takes H.265 in place of H.264 (`HEVC_CAPABILITY`
/// in its `src/h264.rs`). Other servers ignore flags they don't know.
const HEVC: u32 = 0x4856_0000;

impl GraphicsPipelineHandler for ResetHandler {
    fn capabilities(&self) -> Vec<CapabilitySet> {
        vec![
            // Not V10.x: those promise AVC444 as well, which `VtDecoder` doesn't do, and ironrdp drops them.
            CapabilitySet::V8_1 {
                flags: CapabilitiesV81Flags::AVC420_ENABLED | CapabilitiesV81Flags::SMALL_CACHE | CapabilitiesV81Flags::from_bits_retain(HEVC),
            },
            CapabilitySet::V8 { flags: CapabilitiesV8Flags::SMALL_CACHE },
        ]
    }

    fn on_reset_graphics(&mut self, width: u32, height: u32) {
        self.0.lock().unwrap().resize(width as u16, height as u16);
    }
}

struct Egfx {
    inner: GraphicsPipelineClient,
    frame: Arc<Mutex<Frame>>,
}

ironrdp_core::impl_as_any!(Egfx);

impl DvcProcessor for Egfx {
    fn channel_name(&self) -> &str {
        self.inner.channel_name()
    }

    fn start(&mut self, channel_id: u32) -> PduResult<Vec<DvcMessage>> {
        self.inner.start(channel_id)
    }

    fn close(&mut self, channel_id: u32) {
        self.inner.close(channel_id)
    }

    fn process(&mut self, channel_id: u32, payload: &[u8]) -> PduResult<Vec<DvcMessage>> {
        // One undecodable access unit must not end the session; the next keyframe heals it.
        let out = self.inner.process(channel_id, payload).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "EGFX PDU dropped");
            Vec::new()
        });
        let updates = self.inner.drain_output();
        if !updates.is_empty() {
            let mut frame = self.frame.lock().unwrap();
            for u in updates {
                let r = u.region;
                let w = r.right.saturating_sub(r.left);
                frame.blit(r.left, r.top, w, r.bottom.saturating_sub(r.top), &u.data, usize::from(w) * 4);
            }
        }
        Ok(out)
    }
}

impl DvcClientProcessor for Egfx {}

fn h264_decoder() -> Option<Box<dyn ironrdp_egfx::decode::H264Decoder>> {
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    return Some(Box::new(vt::VtDecoder::new()));
    #[cfg(not(any(target_os = "ios", target_os = "macos")))]
    None
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

type Tls = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

/// Wait this long for an address before trying the next one as well.
const HEAD_START: Duration = Duration::from_millis(400);

/// Once an address turned out to be another computer, wait this long for the others.
const LAST_CHANCE: Duration = Duration::from_secs(2);

/// Connect to the first address where `check` succeeds, preferring earlier ones.
fn dial<T>(hosts: &[String], port: u16, mut check: impl FnMut(&str, TcpStream) -> anyhow::Result<T>) -> anyhow::Result<T> {
    let (tx, rx) = channel();
    let mut rest = hosts.iter();
    let mut waiting = 0;
    let mut error = None;
    loop {
        if let Some(host) = rest.next().cloned() {
            let tx = tx.clone();
            waiting += 1;
            std::thread::spawn(move || {
                let connect = || -> anyhow::Result<TcpStream> {
                    let addr = (host.as_str(), port).to_socket_addrs()?.next().context("host not found")?;
                    Ok(TcpStream::connect_timeout(&addr, Duration::from_secs(10))?)
                };
                let tcp = connect().with_context(|| format!("connecting to {host}"));
                let _ = tx.send((host, tcp));
            });
        } else if waiting == 0 {
            return Err(error.unwrap_or_else(|| anyhow::anyhow!("no address")));
        }
        // Another computer at one of the addresses matters more than one that doesn't answer.
        let wrong_key = error.as_ref().is_some_and(|e: &anyhow::Error| e.is::<WrongKey>());
        let answer = if rest.len() > 0 {
            rx.recv_timeout(HEAD_START).ok()
        } else if wrong_key {
            match rx.recv_timeout(LAST_CHANCE) {
                Ok(answer) => Some(answer),
                Err(_) => return Err(error.expect("just checked")),
            }
        } else {
            rx.recv().ok()
        };
        let Some((host, tcp)) = answer else { continue };
        waiting -= 1;
        match tcp.and_then(|tcp| check(&host, tcp)) {
            Ok(found) => return Ok(found),
            Err(e) if wrong_key => tracing::info!("{host}: {e:#}"),
            Err(e) => error = Some(e),
        }
    }
}

/// A connection to the right Mac, up to but not including the login.
struct Link {
    host: String,
    framed: ironrdp_blocking::Framed<Tls>,
    connector: connector::ClientConnector,
    upgraded: ironrdp_blocking::Upgraded,
    server_key: Vec<u8>,
    key: String,
    side: Receiver<Side>,
}

fn secure(config: &Config, host: &str, tcp: TcpStream, frame: &Arc<Mutex<Frame>>) -> anyhow::Result<Link> {
    tcp.set_nodelay(true)?;
    // With another address left to try, don't wait long for something that isn't a Mac.
    tcp.set_read_timeout(Some(Duration::from_secs(if config.hosts.len() > 1 { 6 } else { 20 })))?;
    let egfx = Egfx {
        inner: GraphicsPipelineClient::new(Box::new(ResetHandler(Arc::clone(frame))), h264_decoder()),
        frame: Arc::clone(frame),
    };
    let (side_tx, side) = channel();
    let mut connector = connector::ClientConnector::new(connector_config(config), tcp.local_addr()?)
        .with_static_channel(DrdynvcClient::new().with_dynamic_channel(egfx))
        .with_static_channel(side::SoundChannel::new(side_tx.clone()))
        .with_static_channel(CliprdrClient::new(Box::new(Clipboard::new(side_tx))));

    let mut framed = ironrdp_blocking::Framed::new(tcp);
    let should_upgrade = ironrdp_blocking::connect_begin(&mut framed, &mut connector).context("RDP negotiation")?;
    let (tls, server_key) = tls_upgrade(framed.into_inner_no_leftover(), host)?;
    let key = check_key(&server_key, config.known_key.as_deref())?; // before CredSSP sends anything
    let upgraded = ironrdp_blocking::mark_as_upgraded(should_upgrade, &mut connector);
    tls.sock.set_read_timeout(Some(Duration::from_secs(20)))?;
    Ok(Link { host: host.to_owned(), framed: ironrdp_blocking::Framed::new(tls), connector, upgraded, server_key, key, side })
}

fn run(config: Config, input: Receiver<Input>, frame: Arc<Mutex<Frame>>, on_event: &EventFn) -> anyhow::Result<String> {
    let Link { host, mut framed, connector, upgraded, server_key, key, side } =
        dial(&config.hosts, config.port, |host, tcp| secure(&config, host, tcp, &frame))?;
    let result = ironrdp_blocking::connect_finalize(
        upgraded,
        connector,
        &mut framed,
        &mut NoNetwork,
        host.into(),
        server_key,
        None,
    )
    .and_then(|outcome| outcome.into_connected())
    .context(LoginFailed)?;

    let (w, h) = (result.desktop_size.width, result.desktop_size.height);
    {
        let mut f = frame.lock().unwrap();
        if f.width == 0 {
            f.resize(w, h);
        }
    }
    on_event(Event::Connected { width: w, height: h, key });

    framed.get_inner().0.sock.set_read_timeout(Some(POLL))?;
    active_loop(result, framed, input, side, frame, on_event)
}

/// Read timeout: how often we look at the input queue while the link is quiet.
const POLL: Duration = Duration::from_millis(8);

fn active_loop(
    result: ConnectionResult,
    mut framed: ironrdp_blocking::Framed<Tls>,
    input: Receiver<Input>,
    side: Receiver<Side>,
    frame: Arc<Mutex<Frame>>,
    on_event: &EventFn,
) -> anyhow::Result<String> {
    let mut image = DecodedImage::new(
        ironrdp::graphics::image_processing::PixelFormat::RgbA32,
        result.desktop_size.width,
        result.desktop_size.height,
    );
    let activation = result.activation_factory;
    let mut stage: ActiveStage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: result.enable_server_pointer,
        pointer_software_rendering: result.pointer_software_rendering,
    }
    .build();
    let mut db = Database::new();
    let mut last_seq = 0;

    loop {
        // 1. Input queued by the UI.
        let mut ops = Vec::new();
        for i in input.try_iter() {
            match i {
                Input::Close => {
                    for out in stage.graceful_shutdown()? {
                        if let ActiveStageOutput::ResponseFrame(f) = out {
                            framed.write_all(&f)?;
                        }
                    }
                    return Ok("closed".into());
                }
                Input::Fetch(dir) => fetch(&mut stage, &mut framed, dir, on_event)?,
                Input::Send(dir) => send_files(&mut stage, &mut framed, &dir)?,
                other => ops.extend(to_operation(other)),
            }
        }
        if !ops.is_empty() {
            let events = db.apply(ops);
            let outs = stage.process_fastpath_input(&mut image, &events)?;
            if let Flow::End(reason) = handle(outs, &mut framed, &image, &frame)? {
                return Ok(reason);
            }
        }

        // 2. Server traffic.
        match framed.read_pdu() {
            Ok((action, payload)) => {
                let outs = stage.process(&mut image, action, &payload, None)?;
                match handle(outs, &mut framed, &image, &frame)? {
                    Flow::Go => {}
                    Flow::End(reason) => return Ok(reason),
                    Flow::Reactivate => image = reactivate(&activation, &mut stage, &mut framed, &frame)?,
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(anyhow::Error::new(e).context("connection lost")),
        }

        // 3. Sound and clipboard.
        for s in side.try_iter() {
            match s {
                Side::Audio { aac, data } => on_event(Event::Audio { aac, data }),
                Side::Text(text) => on_event(Event::Clipboard(text)),
                Side::Image(bmp) => on_event(Event::Image(bmp)),
                Side::ImageFailed => on_event(Event::Files(Transfer::Failed)),
                Side::Offer(offer) => on_event(Event::Offer(offer)),
                Side::AnnounceNothing => { clip(&mut stage, &mut framed, |c| c.initiate_copy(&[]))?; }
                Side::Fetch(format) => { clip(&mut stage, &mut framed, |c| c.initiate_paste(format))?; }
                Side::Refuse => { clip(&mut stage, &mut framed, |c| c.submit_format_data(OwnedFormatDataResponse::new_error()))?; }
                Side::Serve(request) => {
                    let path = clipboard(&mut stage)?.requested_file(&request);
                    clip(&mut stage, &mut framed, |c| c.submit_file_contents(files::answer(path.as_deref(), &request)))?;
                }
                Side::Piece(piece) => {
                    let clipboard = clipboard(&mut stage)?;
                    let Some(download) = &mut clipboard.download else { continue };
                    let step = download.piece(&piece);
                    advance(&mut stage, &mut framed, step, on_event)?;
                }
            }
        }

        // 4. Tell the UI when the picture changed.
        let seq = frame.lock().unwrap().seq;
        if seq != last_seq {
            last_seq = seq;
            on_event(Event::Frame);
        }
    }
}

type Reply = PduResult<CliprdrSvcMessages<ironrdp::cliprdr::Client>>;

fn cliprdr(stage: &mut ActiveStage) -> anyhow::Result<&mut CliprdrClient> {
    stage.get_svc_processor_mut::<CliprdrClient>().context("no clipboard channel")
}

fn clipboard(stage: &mut ActiveStage) -> anyhow::Result<&mut Clipboard> {
    cliprdr(stage)?.downcast_backend_mut().context("no clipboard")
}

/// Send what `f` returns. A Mac that can't do it (file copying off) costs the copy, not the session.
fn clip(stage: &mut ActiveStage, framed: &mut ironrdp_blocking::Framed<Tls>, f: impl FnOnce(&mut CliprdrClient) -> Reply) -> anyhow::Result<bool> {
    let reply = match f(cliprdr(stage)?) {
        Ok(reply) => reply,
        Err(e) => {
            tracing::warn!("clipboard: {e}");
            return Ok(false);
        }
    };
    let bytes = stage.process_svc_processor_messages(reply)?;
    framed.write_all(&bytes).context("send")?;
    Ok(true)
}

/// The user wants what the Mac offered.
fn fetch(stage: &mut ActiveStage, framed: &mut ironrdp_blocking::Framed<Tls>, dir: PathBuf, on_event: &EventFn) -> anyhow::Result<()> {
    let clipboard = clipboard(stage)?;
    if clipboard.files.is_empty() {
        clipboard.fetch(ClipboardFormatId::CF_DIB);
        return Ok(());
    }
    // A new number, so that a late piece of a download given up now is not taken for ours.
    let stream = clipboard.download.as_ref().map_or(1, Download::next_stream);
    let mut download = Download::new(dir, clipboard.files.clone(), stream);
    let step = download.step();
    clipboard.download = Some(download);
    advance(stage, framed, step, on_event)
}

/// Ask for the next piece of the running download, or report how it ended.
fn advance(stage: &mut ActiveStage, framed: &mut ironrdp_blocking::Framed<Tls>, step: anyhow::Result<Step>, on_event: &EventFn) -> anyhow::Result<()> {
    let end = match step {
        Ok(Step::NotOurs) => return Ok(()),
        Ok(Step::Ask(request)) => {
            if clip(stage, framed, |c| c.request_file_contents(request))? {
                let percent = clipboard(stage)?.download.as_ref().map_or(0, Download::percent);
                on_event(Event::Files(Transfer::Percent(percent)));
                return Ok(());
            }
            Transfer::Failed
        }
        Ok(Step::Finished) => Transfer::Done,
        Err(e) => {
            tracing::warn!("files from the Mac: {e:#}");
            Transfer::Failed
        }
    };
    clipboard(stage)?.download = None;
    on_event(Event::Files(end));
    Ok(())
}

fn send_files(stage: &mut ActiveStage, framed: &mut ironrdp_blocking::Framed<Tls>, dir: &std::path::Path) -> anyhow::Result<()> {
    let uploads = files::uploads(dir).unwrap_or_else(|e| {
        tracing::warn!("files for the Mac: {e}");
        Vec::new()
    });
    if uploads.is_empty() {
        return Ok(());
    }
    let list = uploads.iter().map(|u| FileDescriptor::new(u.name.clone()).with_file_size(u.size)).collect();
    clipboard(stage)?.upload = uploads;
    clip(stage, framed, |c| c.initiate_file_copy(list))?;
    Ok(())
}

enum Flow {
    Go,
    End(String),
    Reactivate,
}

/// Act on ActiveStage outputs.
fn handle(
    outs: Vec<ActiveStageOutput>,
    framed: &mut ironrdp_blocking::Framed<Tls>,
    image: &DecodedImage,
    frame: &Mutex<Frame>,
) -> anyhow::Result<Flow> {
    for out in outs {
        match out {
            ActiveStageOutput::ResponseFrame(f) => framed.write_all(&f).context("send")?,
            // Legacy bitmap path (before EGFX is up, or if the server never offers it).
            ActiveStageOutput::GraphicsUpdate(r) => {
                let stride = usize::from(image.width()) * 4;
                let start = usize::from(r.top) * stride + usize::from(r.left) * 4;
                let mut f = frame.lock().unwrap();
                f.blit(r.left, r.top, r.right - r.left + 1, r.bottom - r.top + 1, &image.data()[start..], stride);
            }
            ActiveStageOutput::Terminate(reason) => return Ok(Flow::End(format!("{reason}"))),
            ActiveStageOutput::DeactivateAll => return Ok(Flow::Reactivate),
            _ => {}
        }
    }
    Ok(Flow::Go)
}

/// Deactivation-Reactivation Sequence (MS-RDPBCGR 1.3.1.3): the server starts the session over, usually
/// in another size, on the same connection. Returns the new picture for the legacy bitmap path.
fn reactivate(
    activation: &ConnectionActivationFactory,
    stage: &mut ActiveStage,
    framed: &mut ironrdp_blocking::Framed<Tls>,
    frame: &Mutex<Frame>,
) -> anyhow::Result<DecodedImage> {
    framed.get_inner().0.sock.set_read_timeout(Some(Duration::from_secs(20)))?;
    let mut sequence = activation.create();
    let mut buf = ironrdp_core::WriteBuf::new();
    let image = loop {
        buf.clear();
        let written = match sequence.next_pdu_hint() {
            Some(hint) => {
                let pdu = framed.read_by_hint(hint).context("reactivation")?;
                sequence.step(&pdu, None, &mut buf)
            }
            None => sequence.step_no_input(&mut buf),
        };
        if let Some(len) = written.context("reactivation")?.size() {
            framed.write_all(&buf[..len]).context("send")?;
        }
        if let ConnectionActivationState::Finalized {
            desktop_size: size, share_id, enable_server_pointer, pointer_software_rendering, static_channel_chunk_size, ..
        } = sequence.connection_activation_state()
        {
            let ok = stage.reactivate(
                sequence.io_channel_id(),
                sequence.user_channel_id(),
                share_id,
                enable_server_pointer,
                pointer_software_rendering,
                static_channel_chunk_size,
            );
            anyhow::ensure!(ok, "reactivation: bad channel chunk size");
            let mut f = frame.lock().unwrap();
            if (f.width, f.height) != (size.width, size.height) {
                f.resize(size.width, size.height);
            }
            break DecodedImage::new(ironrdp::graphics::image_processing::PixelFormat::RgbA32, size.width, size.height);
        }
    };
    framed.get_inner().0.sock.set_read_timeout(Some(POLL))?;
    Ok(image)
}

fn to_operation(input: Input) -> Option<Operation> {
    Some(match input {
        Input::MouseMove { x, y } => Operation::MouseMove(MousePosition { x, y }),
        Input::MouseButton { button, down: true } => Operation::MouseButtonPressed(button),
        Input::MouseButton { button, down: false } => Operation::MouseButtonReleased(button),
        Input::Wheel { vertical, units } => Operation::WheelRotations(WheelRotations { is_vertical: vertical, rotation_units: units }),
        Input::Key { scancode, down: true } => Operation::KeyPressed(Scancode::from_u16(scancode)),
        Input::Key { scancode, down: false } => Operation::KeyReleased(Scancode::from_u16(scancode)),
        Input::Unicode { ch, down: true } => Operation::UnicodeKeyPressed(ch),
        Input::Unicode { ch, down: false } => Operation::UnicodeKeyReleased(ch),
        Input::Fetch(_) | Input::Send(_) | Input::Close => return None,
    })
}

#[allow(deprecated)] // `enable_audio_playback` must be given, but `audio_playback_mode` replaces it
fn connector_config(c: &Config) -> connector::Config {
    connector::Config {
        credentials: Credentials::UsernamePassword { username: c.username.clone(), password: c.password.clone() },
        domain: None,
        enable_tls: false,
        enable_credssp: true,
        enable_standard_rdp_security: false,
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_layout: 0,
        keyboard_functional_keys_count: 12,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        dig_product_id: String::new(),
        desktop_size: connector::DesktopSize { width: c.width, height: c.height },
        bitmap: None,
        client_build: 0,
        client_name: "macrdp-mobile".to_owned(),
        client_dir: "C:\\Windows\\System32\\mstscax.dll".to_owned(),
        platform: if cfg!(target_os = "ios") { MajorPlatformType::IOS } else { MajorPlatformType::MACINTOSH },
        enable_server_pointer: true,
        request_data: None,
        autologon: false,
        enable_audio_playback: true,
        enable_audio_capture: false,
        audio_playback_mode: Some(connector::AudioPlaybackMode::Client),
        compression_type: None,
        // The app draws its own pointer. Drawn here, it would also paint the library's own picture,
        // which stays black with EGFX, over the desktop.
        pointer_software_rendering: false,
        multitransport_flags: None,
        // Without this, macrdp doesn't offer EGFX and sends plain bitmaps instead.
        support_dyn_vc_gfx_protocol: true,
        rdp_version: RdpVersion::V5_PLUS,
        performance_flags: PerformanceFlags::default(),
        desktop_scale_factor: 0,
        monitor_layout: None,
        monitor_extended_layout: None,
        desktop_physical_size: None,
        desktop_orientation: None,
        device_scale_factor: None,
        relative_mouse_input: false,
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        hardware_id: None,
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        alternate_shell: String::new(),
        work_dir: String::new(),
    }
}

/// CredSSP never needs a KDC for a local macOS account.
struct NoNetwork;

impl sspi::network_client::NetworkClient for NoNetwork {
    fn send(&self, _: &sspi::NetworkRequest) -> sspi::Result<Vec<u8>> {
        Err(sspi::Error::new(sspi::ErrorKind::NoAuthenticatingAuthority, "Kerberos is not supported"))
    }
}

fn tls_upgrade(tcp: TcpStream, host: &str) -> anyhow::Result<(Tls, Vec<u8>)> {
    #[allow(deprecated)] // ring has no post-quantum KX; fine for RDP, and it cross-compiles to iOS without cmake
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    // macrdp's cert is self-signed, so there is no chain to verify; `check_key` compares its key
    // with the remembered one instead. The handshake signature is still verified.
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
        .with_no_client_auth();
    config.resumption = rustls::client::Resumption::disabled(); // CredSSP forbids resumption
    let name = rustls::pki_types::ServerName::try_from(host.to_owned())?;
    let mut tls = rustls::StreamOwned::new(rustls::ClientConnection::new(Arc::new(config), name)?, tcp);
    tls.flush()?;
    let cert = tls.conn.peer_certificates().and_then(|c| c.first()).context("server sent no certificate")?;
    let key = server_public_key(cert)?;
    Ok((tls, key))
}

fn server_public_key(cert: &[u8]) -> anyhow::Result<Vec<u8>> {
    use x509_cert::der::Decode as _;
    let cert = x509_cert::Certificate::from_der(cert)?;
    Ok(cert
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .as_bytes()
        .context("bad public key")?
        .to_owned())
}

#[derive(Debug)]
struct AcceptAny(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_link_failures_are_retried() {
        let io = || anyhow::Error::new(std::io::Error::other("reset"));
        assert!(should_retry(&io().context("connection lost")));
        assert!(!should_retry(&io().context(LoginFailed)));
    }

    #[test]
    fn only_the_remembered_key_is_accepted() {
        let key = check_key(b"mac", None).unwrap();
        assert_eq!(key.len(), 64);
        assert!(check_key(b"mac", Some(&key)).is_ok());
        let WrongKey(found) = check_key(b"other", Some(&key)).unwrap_err();
        assert!(check_key(b"other", Some(&found)).is_ok());
        assert!(check_key(b"mac", Some("")).is_err());
    }

    #[test]
    fn a_second_address_is_used_when_the_first_is_not_our_mac() {
        let (a, b) = ("127.0.0.1".to_owned(), "127.1".to_owned());
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let hosts = [a.clone(), b.clone()];
        let mut tried = Vec::new();
        assert_eq!(dial(&hosts, port, |h, _| { tried.push(h.to_owned()); Ok(h.to_owned()) }).unwrap(), a);
        assert_eq!(tried, [a.clone()], "the second is left alone when the first answers");
        let only_b = |h: &str, _| if h == b { Ok(h.to_owned()) } else { Err(WrongKey("x".into()).into()) };
        assert_eq!(dial(&hosts, port, only_b).unwrap(), b);
        // The wrong Mac is reported even if the other address fails later for a lesser reason.
        let none = |h: &str, _| -> anyhow::Result<()> { if h == b { Err(anyhow::anyhow!("no")) } else { Err(WrongKey("x".into()).into()) } };
        assert!(dial(&hosts, port, none).unwrap_err().is::<WrongKey>());
        assert!(dial(&[], port, none).is_err());
        // Nor does an address that never answers hold that report up.
        let begun = std::time::Instant::now();
        assert!(dial(&["192.0.2.1".to_owned(), a.clone()], port, none).unwrap_err().is::<WrongKey>());
        assert!(begun.elapsed() < Duration::from_secs(4));
    }

    /// Without either, macrdp sends plain bitmaps or H.264, and the picture still looks right.
    #[test]
    fn asks_for_egfx_with_h265() {
        let config = Config { hosts: vec![], port: 0, username: String::new(), password: String::new(), width: 0, height: 0, known_key: None };
        assert!(connector_config(&config).support_dyn_vc_gfx_protocol);
        let frame = Arc::new(Mutex::new(Frame::default()));
        let mut egfx = Egfx { inner: GraphicsPipelineClient::new(Box::new(ResetHandler(Arc::clone(&frame))), h264_decoder()), frame };
        let sent = egfx.start(0).unwrap().iter().flat_map(|m| ironrdp_core::encode_vec(m.as_ref()).unwrap()).collect::<Vec<u8>>();
        let flags = (HEVC | (CapabilitiesV81Flags::AVC420_ENABLED | CapabilitiesV81Flags::SMALL_CACHE).bits()).to_le_bytes();
        assert!(sent.windows(4).any(|w| w == flags), "{sent:x?}");
    }

    /// With EGFX the picture is not in the library's `image`, so a pointer drawn there would
    /// put black over the desktop wherever the finger moves.
    #[test]
    fn moving_the_pointer_leaves_the_picture_alone() {
        let c = Config { hosts: vec![], port: 0, username: String::new(), password: String::new(), width: 640, height: 480, known_key: None };
        let c = connector_config(&c);
        let mut stage = ActiveStageBuilder {
            static_channels: ironrdp::svc::StaticChannelSet::new(),
            user_channel_id: 1002,
            io_channel_id: 1003,
            message_channel_id: None,
            share_id: 0,
            compression_type: None,
            enable_server_pointer: c.enable_server_pointer,
            pointer_software_rendering: c.pointer_software_rendering,
        }
        .build();
        let mut image = DecodedImage::new(ironrdp::graphics::image_processing::PixelFormat::RgbA32, 640, 480);
        // A white 32 by 32 pointer: cache index, hotspot, size, mask lengths, masks.
        let mut pointer: Vec<u8> = [0u16, 0, 0, 32, 32, 128, 3072].iter().flat_map(|v| v.to_le_bytes()).collect();
        pointer.extend([0xff; 3072]);
        pointer.extend([0; 128]);
        let mut pdu = vec![0, 0x80 | ((pointer.len() + 6) >> 8) as u8, (pointer.len() + 6) as u8, 0x09];
        pdu.extend((pointer.len() as u16).to_le_bytes());
        pdu.extend(pointer);
        let mut outs = stage.process(&mut image, ironrdp::pdu::Action::FastPath, &pdu, None).unwrap();
        for (x, y) in [(100, 100), (500, 400)] {
            let events = Database::new().apply(to_operation(Input::MouseMove { x, y }));
            outs.extend(stage.process_fastpath_input(&mut image, &events).unwrap());
        }
        let painted: Vec<_> = outs.iter().filter_map(|o| if let ActiveStageOutput::GraphicsUpdate(r) = o { Some(r) } else { None }).collect();
        assert!(painted.is_empty(), "{painted:?}");
    }

    #[test]
    fn blit_clips_to_frame() {
        let mut f = Frame::default();
        f.resize(4, 2);
        let src = [7u8; 3 * 2 * 4];
        f.blit(2, 1, 3, 2, &src, 3 * 4); // only 2x1 lands inside
        assert_eq!(&f.rgba[(4 + 2) * 4..(4 + 4) * 4], &[7u8; 8]);
        assert!(f.rgba[..(4 + 2) * 4].iter().all(|&b| b == 0));
    }
}
