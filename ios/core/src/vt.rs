//! H.264 or H.265 → RGBA via VideoToolbox (hardware decode on iPhone and Mac).
//!
//! EGFX hands us one AVC420 access unit per call in AVC framing (4-byte big-endian
//! length per NAL). SPS/PPS arrive in-band on keyframes; we pull them out to build
//! the `CMVideoFormatDescription`, and pass the remaining NALs to VideoToolbox.
//! Adapted from macrdp's `src/camera/decode.rs`; all FFI stays in this file.

use std::ffi::c_void;
use std::os::raw::c_int;
use std::ptr;

use core_foundation::base::TCFType;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use ironrdp_egfx::decode::{DecodedFrame, DecoderError, DecoderResult, H264Decoder};

type OsStatus = i32;
type CfTypeRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CmTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

type OutputCallback = extern "C" fn(*mut c_void, *mut c_void, OsStatus, u32, CfTypeRef, CmTime, CmTime);

#[repr(C)]
struct OutputCallbackRecord {
    callback: OutputCallback,
    ref_con: *mut c_void,
}

const BGRA: i32 = 0x4247_5241; // kCVPixelFormatType_32BGRA ('BGRA')
const LOCK_READ_ONLY: u64 = 1;

#[allow(clippy::duplicated_attributes)]
#[link(name = "CoreFoundation", kind = "framework")]
#[link(name = "CoreMedia", kind = "framework")]
#[link(name = "CoreVideo", kind = "framework")]
#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    fn CFRelease(cf: CfTypeRef);
    fn CFRetain(cf: CfTypeRef) -> CfTypeRef;
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CfTypeRef,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        nal_header_len: c_int,
        out: *mut CfTypeRef,
    ) -> OsStatus;
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        allocator: CfTypeRef,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        nal_header_len: c_int,
        extensions: CfTypeRef,
        out: *mut CfTypeRef,
    ) -> OsStatus;
    fn CMBlockBufferCreateWithMemoryBlock(
        a: CfTypeRef,
        mem: *mut c_void,
        len: usize,
        block_alloc: CfTypeRef,
        src: *const c_void,
        offset: usize,
        data_len: usize,
        flags: u32,
        out: *mut CfTypeRef,
    ) -> OsStatus;
    fn CMBlockBufferReplaceDataBytes(src: *const c_void, dst: CfTypeRef, offset: usize, len: usize) -> OsStatus;
    fn CMSampleBufferCreateReady(
        a: CfTypeRef,
        data: CfTypeRef,
        fmt: CfTypeRef,
        n: isize,
        nt: isize,
        timing: *const c_void,
        ns: isize,
        sizes: *const usize,
        out: *mut CfTypeRef,
    ) -> OsStatus;
    fn VTDecompressionSessionCreate(
        a: CfTypeRef,
        fmt: CfTypeRef,
        spec: CfTypeRef,
        attrs: CfTypeRef,
        cb: *const OutputCallbackRecord,
        out: *mut CfTypeRef,
    ) -> OsStatus;
    fn VTDecompressionSessionDecodeFrame(s: CfTypeRef, sb: CfTypeRef, flags: u32, rc: *mut c_void, info: *mut u32) -> OsStatus;
    fn VTDecompressionSessionWaitForAsynchronousFrames(s: CfTypeRef) -> OsStatus;
    fn VTDecompressionSessionInvalidate(s: CfTypeRef);
    fn CVPixelBufferGetWidth(pb: CfTypeRef) -> usize;
    fn CVPixelBufferGetHeight(pb: CfTypeRef) -> usize;
    fn CVPixelBufferGetBytesPerRow(pb: CfTypeRef) -> usize;
    fn CVPixelBufferGetBaseAddress(pb: CfTypeRef) -> *mut c_void;
    fn CVPixelBufferLockBaseAddress(pb: CfTypeRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pb: CfTypeRef, flags: u64) -> i32;
}

/// Where the output callback parks the decoded (retained) pixel buffer.
struct Slot {
    image: CfTypeRef,
    status: OsStatus,
}

extern "C" fn on_output(ref_con: *mut c_void, _: *mut c_void, status: OsStatus, _: u32, image: CfTypeRef, _: CmTime, _: CmTime) {
    // SAFETY: ref_con is the boxed Slot owned by VtDecoder, alive while the session is.
    let slot = unsafe { &mut *(ref_con as *mut Slot) };
    slot.status = status;
    if status == 0 && !image.is_null() {
        slot.image = unsafe { CFRetain(image) };
    }
}

pub struct VtDecoder {
    /// Present only in H.265.
    vps: Vec<u8>,
    sps: Vec<u8>,
    pps: Vec<u8>,
    fmt: CfTypeRef,
    session: CfTypeRef,
    slot: Box<Slot>,
}

// SAFETY: the CF handles are only used from the RDP session thread that owns the decoder.
unsafe impl Send for VtDecoder {}

impl VtDecoder {
    pub fn new() -> Self {
        Self {
            vps: Vec::new(),
            sps: Vec::new(),
            pps: Vec::new(),
            fmt: ptr::null(),
            session: ptr::null(),
            slot: Box::new(Slot { image: ptr::null(), status: 0 }),
        }
    }

    fn teardown(&mut self) {
        unsafe {
            if !self.session.is_null() {
                VTDecompressionSessionInvalidate(self.session);
                CFRelease(self.session);
            }
            if !self.fmt.is_null() {
                CFRelease(self.fmt);
            }
        }
        self.session = ptr::null();
        self.fmt = ptr::null();
    }

    fn build(&mut self) -> DecoderResult<()> {
        self.teardown();
        let ptrs = [self.vps.as_ptr(), self.sps.as_ptr(), self.pps.as_ptr()];
        let sizes = [self.vps.len(), self.sps.len(), self.pps.len()];
        let mut fmt = ptr::null();
        let st = unsafe {
            if self.vps.is_empty() {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(ptr::null(), 2, ptrs[1..].as_ptr(), sizes[1..].as_ptr(), 4, &mut fmt)
            } else {
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(ptr::null(), 3, ptrs.as_ptr(), sizes.as_ptr(), 4, ptr::null(), &mut fmt)
            }
        };
        if st != 0 {
            return Err(DecoderError::msg(format!("CMVideoFormatDescriptionCreateFromParameterSets {st}")));
        }
        // Ask for BGRA so the copy-out below is a byte swizzle, not a colour conversion.
        let key = unsafe { CFString::wrap_under_get_rule(kCVPixelBufferPixelFormatTypeKey) };
        let attrs = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), CFNumber::from(BGRA).as_CFType())]);
        let record = OutputCallbackRecord { callback: on_output, ref_con: (&mut *self.slot as *mut Slot).cast() };
        let mut session = ptr::null();
        let st = unsafe { VTDecompressionSessionCreate(ptr::null(), fmt, ptr::null(), attrs.as_CFTypeRef(), &record, &mut session) };
        if st != 0 {
            unsafe { CFRelease(fmt) };
            return Err(DecoderError::msg(format!("VTDecompressionSessionCreate {st}")));
        }
        self.fmt = fmt;
        self.session = session;
        Ok(())
    }

    fn decode_avcc(&mut self, avcc: &[u8]) -> DecoderResult<DecodedFrame> {
        unsafe {
            let mut block = ptr::null();
            let st = CMBlockBufferCreateWithMemoryBlock(ptr::null(), ptr::null_mut(), avcc.len(), ptr::null(), ptr::null(), 0, avcc.len(), 0, &mut block);
            if st != 0 {
                return Err(DecoderError::msg(format!("CMBlockBufferCreate {st}")));
            }
            CMBlockBufferReplaceDataBytes(avcc.as_ptr().cast(), block, 0, avcc.len());
            let mut sample = ptr::null();
            let size = avcc.len();
            let st = CMSampleBufferCreateReady(ptr::null(), block, self.fmt, 1, 0, ptr::null(), 1, &size, &mut sample);
            CFRelease(block);
            if st != 0 {
                return Err(DecoderError::msg(format!("CMSampleBufferCreateReady {st}")));
            }
            self.slot.image = ptr::null();
            // Flags 0 = synchronous: the output callback has run when this returns.
            let st = VTDecompressionSessionDecodeFrame(self.session, sample, 0, ptr::null_mut(), ptr::null_mut());
            VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            CFRelease(sample);
            if st != 0 || self.slot.image.is_null() {
                return Err(DecoderError::msg(format!("VTDecompressionSessionDecodeFrame {st}/{}", self.slot.status)));
            }
            let pb = self.slot.image;
            self.slot.image = ptr::null();
            let frame = copy_bgra_to_rgba(pb);
            CFRelease(pb);
            Ok(frame)
        }
    }
}

/// Copy a locked BGRA CVPixelBuffer out as tightly packed RGBA.
unsafe fn copy_bgra_to_rgba(pb: CfTypeRef) -> DecodedFrame {
    unsafe {
        CVPixelBufferLockBaseAddress(pb, LOCK_READ_ONLY);
        let (w, h, stride) = (CVPixelBufferGetWidth(pb), CVPixelBufferGetHeight(pb), CVPixelBufferGetBytesPerRow(pb));
        let base = CVPixelBufferGetBaseAddress(pb) as *const u8;
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            let src = std::slice::from_raw_parts(base.add(y * stride), w * 4);
            bgra_row_to_rgba(src, &mut out[y * w * 4..(y + 1) * w * 4]);
        }
        CVPixelBufferUnlockBaseAddress(pb, LOCK_READ_ONLY);
        DecodedFrame::new(out, w as u32, h as u32)
    }
}

fn bgra_row_to_rgba(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        d.copy_from_slice(&[s[2], s[1], s[0], 255]);
    }
}

impl Drop for VtDecoder {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// Split an access unit into NAL units. macrdp (like mstsc) sends Annex-B start
/// codes; ironrdp documents AVC length prefixes. Accept both.
fn nals(data: &[u8]) -> Vec<&[u8]> {
    if data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1]) { annexb_nals(data) } else { avc_nals(data).collect() }
}

fn annexb_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new(); // (start-code offset, payload offset)
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let sc = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            starts.push((sc, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    starts.iter().enumerate().map(|(k, &(_, p))| &data[p..starts.get(k + 1).map_or(data.len(), |n| n.0)]).collect()
}

/// Iterate AVC-framed NAL units (4-byte big-endian length prefix).
fn avc_nals(mut data: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        if data.len() < 4 {
            return None;
        }
        let len = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let nal = data.get(4..4 + len)?;
        data = &data[4 + len..];
        Some(nal)
    })
}

impl H264Decoder for VtDecoder {
    fn decode(&mut self, data: &[u8]) -> DecoderResult<DecodedFrame> {
        let mut avcc = Vec::with_capacity(data.len());
        let mut params_changed = false;
        let nals: Vec<_> = nals(data).into_iter().filter(|n| !n.is_empty()).collect();
        // A keyframe starts with its parameter sets: an H.265 VPS (0x40) or an H.264 SPS.
        match nals.first().map(|n| n[0]) {
            Some(0x40) if self.vps != nals[0] => (self.vps, params_changed) = (nals[0].to_vec(), true),
            Some(b) if b & 0x9f == 0x07 && !self.vps.is_empty() => (self.vps, params_changed) = (Vec::new(), true),
            _ => {}
        }
        for nal in nals {
            // H.265 numbers these 32 to 35; map them to H.264's.
            let kind = if self.vps.is_empty() {
                nal[0] & 0x1f
            } else {
                match nal[0] >> 1 & 0x3f { 32 | 35 => 9, 33 => 7, 34 => 8, _ => 0 }
            };
            match kind {
                7 if self.sps != nal => (self.sps, params_changed) = (nal.to_vec(), true),
                8 if self.pps != nal => (self.pps, params_changed) = (nal.to_vec(), true),
                7 | 8 | 9 => {}
                _ => {
                    avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    avcc.extend_from_slice(nal);
                }
            }
        }
        if params_changed || self.session.is_null() {
            if self.sps.is_empty() || self.pps.is_empty() {
                return Err(DecoderError::msg("no SPS/PPS yet"));
            }
            self.build()?;
        }
        if avcc.is_empty() {
            return Err(DecoderError::msg("access unit without slices"));
        }
        self.decode_avcc(&avcc)
    }

    fn reset(&mut self) {
        self.teardown();
        self.vps.clear();
        self.sps.clear();
        self.pps.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_avc_nals_and_stops_on_truncation() {
        let data = [0, 0, 0, 2, 0x67, 1, 0, 0, 0, 1, 0x68, 0, 0, 0, 9, 0x65];
        let nals: Vec<_> = avc_nals(&data).collect();
        assert_eq!(nals, vec![&[0x67, 1][..], &[0x68][..]]);
    }

    #[test]
    fn splits_annexb_with_3_and_4_byte_start_codes() {
        let data = [0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 3, 4];
        assert_eq!(nals(&data), vec![&[0x67, 1][..], &[0x68, 2][..], &[0x65, 3, 4][..]]);
    }

    /// Two frames macrdp encoded (its `encodes_h265` test writes the file).
    #[test]
    fn decodes_macrdps_h265() {
        let mut data = &include_bytes!("../tests/hevc.bin")[..];
        let mut decoder = VtDecoder::new();
        for _ in 0..2 {
            let len = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
            let frame = decoder.decode(&data[4..4 + len]).unwrap();
            let px = &frame.data()[..4];
            assert!([0xcc, 0x77, 0x33].iter().zip(px).all(|(a, b)| u8::abs_diff(*a, *b) < 6), "{px:x?}");
            data = &data[4 + len..];
        }
    }

    #[test]
    fn swizzles_bgra() {
        let mut out = [0u8; 4];
        bgra_row_to_rgba(&[1, 2, 3, 0], &mut out);
        assert_eq!(out, [3, 2, 1, 255]);
    }
}
