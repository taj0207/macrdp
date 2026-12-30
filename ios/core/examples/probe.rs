//! Connect to a macrdp server from the Mac, run for a few seconds, save the last
//! frame as PNG. Proves the core works before it goes on a phone.
//!
//!   MRC_PASSWORD=... cargo run --example probe -- <host> <port> <user> [secs] [out.png]
//!
//! MRC_TYPE="789": type these characters, one a second (commands for fakemac). MRC_DIR=<dir>: fetch images
//! and files the Mac offers into it. MRC_SEND=<dir>: offer its files to the Mac. AAC goes to <out>.aac.

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use macrdp_mobile_core::{Config, Event, Input, Session, Transfer};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(std::env::var("RUST_LOG").unwrap_or("warn".into())).init();
    let a: Vec<String> = std::env::args().collect();
    let (host, port, user) = (a[1].clone(), a[2].parse()?, a[3].clone());
    let secs: u64 = a.get(4).map_or(Ok(5), |s| s.parse())?;
    let out = a.get(5).cloned().unwrap_or("probe.png".into());
    let password = std::env::var("MRC_PASSWORD")?;

    let (tx, rx) = channel();
    let session = Session::start(
        Config { hosts: host.split(',').map(str::to_owned).collect(), port, username: user, password, width: 1170, height: 2532 / 2, known_key: None },
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    );

    let start = Instant::now();
    let (mut frames, mut sound, mut loudest) = (0u32, 0usize, 0u16);
    let deadline = start + Duration::from_secs(secs);
    let mut moved = false;
    let mut aac = Vec::new();
    let mut keys = std::env::var("MRC_TYPE").unwrap_or_default().chars().collect::<std::collections::VecDeque<_>>();
    let mut next_key = start + Duration::from_secs(4);
    let dir = std::env::var_os("MRC_DIR").map(std::path::PathBuf::from);
    while let Ok(e) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if Instant::now() >= next_key
            && let Some(ch) = keys.pop_front()
        {
            next_key = Instant::now() + Duration::from_secs(1);
            session.send(Input::Unicode { ch, down: true });
            session.send(Input::Unicode { ch, down: false });
        }
        match e {
            Event::Connected { width, height, .. } => {
                println!("connected {width}x{height} after {:?}", start.elapsed());
                if let Some(dir) = std::env::var_os("MRC_SEND") {
                    std::thread::sleep(Duration::from_secs(1)); // the clipboard channel starts after the login
                    session.send(Input::Send(dir.into()));
                }
            }
            Event::Frame => {
                frames += 1;
                if !moved {
                    moved = true;
                    session.send(Input::MouseMove { x: 100, y: 100 }); // exercise the input path
                }
            }
            Event::Audio { aac: true, data } => {
                sound += 1024 * 4;
                // ADTS header, so that afplay and ffmpeg can read the file.
                let len = data.len() + 7;
                aac.extend_from_slice(&[0xff, 0xf1, 0x50, 0x80 | (len >> 11) as u8, (len >> 3) as u8, ((len & 7) << 5) as u8 | 0x1f, 0xfc]);
                aac.extend_from_slice(&data);
            }
            Event::Audio { aac: false, data: pcm } => {
                sound += pcm.len();
                let peak = pcm.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max();
                loudest = loudest.max(peak.unwrap_or(0));
            }
            // The content stays off the terminal: it is the real clipboard.
            Event::Clipboard(text) => println!("clipboard: {} characters", text.chars().count()),
            Event::Offer(offer) => {
                println!("offer: {offer:?}");
                if let (Some(_), Some(dir)) = (offer, &dir) {
                    session.send(Input::Fetch(dir.clone()));
                }
            }
            Event::Image(bmp) => {
                println!("image: {} bytes", bmp.len());
                std::fs::write(dir.as_ref().expect("asked for").join("image.bmp"), bmp)?;
            }
            Event::Files(Transfer::Percent(_)) => {}
            Event::Files(t) => println!("files: {t:?}"),
            Event::KeyChanged(_) => unreachable!("no known_key given"),
            Event::Disconnected { reason: r, .. } => {
                println!("disconnected: {r}");
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    println!("{frames} frame events in {:?}", start.elapsed());
    println!("{:.1} s of sound, peak {loudest}, {} bytes of AAC", sound as f64 / (44_100.0 * 4.0), aac.len());
    if !aac.is_empty() {
        std::fs::write(format!("{out}.aac"), aac)?;
    }

    session.with_frame(|f| -> anyhow::Result<()> {
        let nonblack = f.rgba.chunks_exact(4).filter(|p| p[0] > 16 || p[1] > 16 || p[2] > 16).count();
        println!("frame {}x{} seq={} non-black pixels={}", f.width, f.height, f.seq, nonblack);
        if f.width > 0 {
            let mut enc = png::Encoder::new(std::fs::File::create(&out)?, f.width.into(), f.height.into());
            enc.set_color(png::ColorType::Rgba);
            enc.write_header()?.write_image_data(&f.rgba)?;
            println!("saved {out}");
        }
        Ok(())
    })?;
    session.send(Input::Close);
    std::thread::sleep(Duration::from_millis(300));
    Ok(())
}
