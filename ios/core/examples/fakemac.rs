//! Stand-in Mac for testing the app: serves a still test picture and prints every
//! input event it receives, one per line, without touching the real desktop.
//!
//!   cargo run --example fakemac -- <port> <cert.pem> <key.pem>      (login: test / test)

use std::num::{NonZeroU16, NonZeroUsize};
use std::path::Path;
use std::time::Duration;

use ironrdp::pdu::rdp::capability_sets::BitmapCodecs;
use ironrdp_server::tokio;
use ironrdp_server::{
    BitmapUpdate, Credentials, DesktopSize, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RdpServer,
    RdpServerDisplay, RdpServerDisplayUpdates, RdpServerInputHandler, TlsIdentityCtx,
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

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    #[allow(deprecated)] // no post-quantum KX in ring; irrelevant for a loopback test
    rustls::crypto::ring::default_provider().install_default().expect("first provider");
    let a: Vec<String> = std::env::args().collect();
    let tls = TlsIdentityCtx::init_from_paths(Path::new(&a[2]), Path::new(&a[3]))?;
    let acceptor = tls.make_acceptor()?;
    let mut server = RdpServer::builder()
        .with_addr(([127, 0, 0, 1], a[1].parse::<u16>()?))
        .with_hybrid(acceptor, tls.pub_key)
        .with_input_handler(Fake)
        .with_display_handler(Fake)
        .with_bitmap_codecs(BitmapCodecs(Vec::new())) // plain bitmaps: the app has no bitmap codecs
        .build();
    server.set_credentials(Some(Credentials { username: "test".into(), password: "test".into(), domain: None }));
    server.run().await
}
