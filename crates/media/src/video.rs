//! Camera capture: default video device -> JPEG frames stamped on the uptime
//! clock, via an `AVCaptureSession` with a video data output.

use crate::shared::{Shared, VideoFrame};
use crate::{MediaKind, clock, permission};
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession,
    AVCaptureSessionPreset640x480, AVCaptureSessionPreset960x540, AVCaptureSessionPreset1280x720,
    AVCaptureVideoDataOutput, AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
};
use objc2_core_media::{CMSampleBuffer, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Frames kept per second. Cameras deliver 30; half of that is plenty to see
/// hands on a keyboard and halves the encoding work.
const TARGET_FPS: u64 = 15;
const FRAME_INTERVAL_NS: u64 = 1_000_000_000 / TARGET_FPS;
/// Keep a frame if at least this long has passed since the last kept one.
/// Slightly under the interval so a 15 fps source with jitter is not halved.
const MIN_FRAME_GAP_NS: u64 = FRAME_INTERVAL_NS * 9 / 10;
const JPEG_QUALITY: u8 = 70;
/// Longest side of a stored frame. Evidence of hands on a keyboard does not
/// need more, and it keeps a frame around 20-40 KB.
const MAX_FRAME_SIDE: usize = 640;

/// Body of the video worker thread. Owns the capture session for as long as
/// capture is wanted; returns once `stop` is set.
pub(crate) fn run(shared: Arc<Shared>, generation: u64, stop: Arc<AtomicBool>) {
    let cancelled = || stop.load(Ordering::Relaxed);
    if let Err(reason) = permission::ensure(MediaKind::Video, &cancelled) {
        shared.fail_video(generation, reason);
        return;
    }
    if cancelled() {
        return;
    }
    let camera = match Camera::open(&shared, generation) {
        Ok(camera) => camera,
        Err(reason) => {
            shared.fail_video(generation, reason);
            return;
        }
    };
    while !cancelled() {
        std::thread::park_timeout(Duration::from_millis(100));
    }
    drop(camera);
}

struct Camera {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    /// Serial queue the delegate is called on.
    queue: DispatchRetained<DispatchQueue>,
    // The output does not retain its delegate; this keeps it alive for as
    // long as the output may call it. Declared last so it is dropped last.
    _delegate: Retained<FrameDelegate>,
}

impl Camera {
    fn open(shared: &Arc<Shared>, generation: u64) -> Result<Self, String> {
        // SAFETY: AVFoundation capture objects may be created and configured
        // on any thread; they are only used from this one. Every object
        // passed is a valid, retained instance of the expected class.
        unsafe {
            let media_type = AVMediaTypeVideo.ok_or("Camera capture is unavailable")?;
            let device =
                AVCaptureDevice::defaultDeviceWithMediaType(media_type).ok_or("No camera found")?;
            let name = device.localizedName().to_string();
            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device)
                .map_err(|e| format!("Could not open the camera: {}", e.localizedDescription()))?;

            let session = AVCaptureSession::new();
            session.beginConfiguration();
            // Smallest preset the camera offers; many external cameras have
            // no 4:3 VGA mode at all.
            for preset in [
                AVCaptureSessionPreset640x480,
                AVCaptureSessionPreset960x540,
                AVCaptureSessionPreset1280x720,
            ] {
                if session.canSetSessionPreset(preset) {
                    session.setSessionPreset(preset);
                    break;
                }
            }
            if !session.canAddInput(&input) {
                session.commitConfiguration();
                return Err("The camera cannot be used for capture".into());
            }
            session.addInput(&input);

            let output = AVCaptureVideoDataOutput::new();
            output.setVideoSettings(Some(&video_settings(None)));
            output.setAlwaysDiscardsLateVideoFrames(true);

            let delegate = FrameDelegate::new(FrameSink {
                shared: shared.clone(),
                generation,
                last_kept_ns: AtomicU64::new(0),
                scratch: Mutex::new(Vec::new()),
            });
            let queue = DispatchQueue::new("hte.media.video-frames", DispatchQueueAttr::SERIAL);
            output.setSampleBufferDelegate_queue(
                Some(ProtocolObject::from_ref(&*delegate)),
                Some(&queue),
            );
            // From here on `camera`'s destructor detaches the delegate on
            // every exit path, including the error returns below.
            let camera = Self {
                session,
                output,
                queue,
                _delegate: delegate,
            };
            let (session, output) = (&camera.session, &camera.output);
            if !session.canAddOutput(output) {
                session.commitConfiguration();
                return Err("The camera cannot deliver video frames".into());
            }
            session.addOutput(output);
            session.commitConfiguration();

            // Have AVFoundation scale frames down before they reach us. If it
            // does not honour this, `FrameSink` decimates what arrives.
            let native =
                CMVideoFormatDescriptionGetDimensions(&device.activeFormat().formatDescription());
            let side = |n: i32| usize::try_from(n).unwrap_or(0);
            if let Some(size) = scaled_size(side(native.width), side(native.height)) {
                output.setVideoSettings(Some(&video_settings(Some(size))));
            }

            // Blocks until the session is running (or has failed to start).
            session.startRunning();
            if !session.isRunning() {
                return Err("The camera did not start".into());
            }
            crate::shared::lock(&shared.video).set_device(generation, Some(name));
            Ok(camera)
        }
    }
}

/// Output settings: BGRA (what the JPEG encoder takes as-is), optionally
/// scaled to `size`.
fn video_settings(size: Option<(usize, usize)>) -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: the keys are immutable CFString constants, toll-free bridged
    // to NSString.
    let key = |cf: &'static objc2_core_foundation::CFString| -> &'static NSString {
        unsafe { &*(cf as *const _ as *const NSString) }
    };
    let (format_key, width_key, height_key) = unsafe {
        (
            key(kCVPixelBufferPixelFormatTypeKey),
            key(kCVPixelBufferWidthKey),
            key(kCVPixelBufferHeightKey),
        )
    };
    let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
    match size {
        None => NSDictionary::from_slices(&[format_key], &[&*format as &AnyObject]),
        Some((width, height)) => {
            let width = NSNumber::new_usize(width);
            let height = NSNumber::new_usize(height);
            NSDictionary::from_slices(
                &[format_key, width_key, height_key],
                &[
                    &*format as &AnyObject,
                    &*width as &AnyObject,
                    &*height as &AnyObject,
                ],
            )
        }
    }
}

/// The size to scale a `width` x `height` frame to so its longest side is at
/// most [`MAX_FRAME_SIDE`], keeping the aspect ratio and even dimensions.
/// `None` if it is already small enough (or degenerate).
pub(crate) fn scaled_size(width: usize, height: usize) -> Option<(usize, usize)> {
    let longest = width.max(height);
    if width == 0 || height == 0 || longest <= MAX_FRAME_SIDE {
        return None;
    }
    let scale = |side: usize| ((side * MAX_FRAME_SIDE + longest / 2) / longest).max(2) & !1;
    Some((scale(width), scale(height)))
}

/// Integer factor by which to decimate a frame that still arrives larger
/// than requested.
pub(crate) fn decimation(width: usize, height: usize) -> usize {
    width.max(height).div_ceil(MAX_FRAME_SIDE).max(1)
}

impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: same thread that created the session. `stopRunning` blocks
        // until capture has stopped (and is harmless if it never started).
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None, None);
        }
        // A callback may still be in flight on the frame queue; wait for it
        // before the delegate is released.
        self.queue.exec_sync(|| {});
    }
}

/// What the delegate needs to turn a sample buffer into a [`VideoFrame`].
struct FrameSink {
    shared: Arc<Shared>,
    generation: u64,
    last_kept_ns: AtomicU64,
    /// Reused row-packing buffer, for pixel buffers whose rows are padded.
    scratch: Mutex<Vec<u8>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "HTEMediaVideoFrameDelegate"]
    #[ivars = FrameSink]
    struct FrameDelegate;

    unsafe impl NSObjectProtocol for FrameDelegate {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for FrameDelegate {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        unsafe fn capture_output(
            &self,
            _output: &AVCaptureOutput,
            sample_buffer: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            // Called on the frame queue by AVFoundation: a panic must not
            // unwind into Objective-C.
            let _ = catch_unwind(AssertUnwindSafe(|| self.ivars().handle(sample_buffer)));
        }
    }
);

impl FrameDelegate {
    fn new(sink: FrameSink) -> Retained<Self> {
        let this = Self::alloc().set_ivars(sink);
        // SAFETY: plain `-[NSObject init]`.
        unsafe { msg_send![super(this), init] }
    }
}

impl FrameSink {
    fn handle(&self, sample_buffer: &CMSampleBuffer) {
        if !crate::shared::lock(&self.shared.video).is_current(self.generation) {
            return;
        }
        let now = clock::uptime_ns();
        // Capture sessions stamp frames on the host-time clock, i.e. uptime.
        // SAFETY: `sample_buffer` is valid for the duration of the callback.
        let pts = unsafe { sample_buffer.presentation_time_stamp() };
        let pts_ns = cmtime_to_ns(pts.value, pts.timescale)
            .map_or(now, |ns| clock::plausible_or(ns, now, 2_000_000_000, now));

        // Throttle before doing any pixel work.
        let last = self.last_kept_ns.load(Ordering::Relaxed);
        if last != 0 && pts_ns < last.saturating_add(MIN_FRAME_GAP_NS) {
            return;
        }

        // SAFETY: as above.
        let Some(pixels) = (unsafe { sample_buffer.image_buffer() }) else {
            return;
        };
        if CVPixelBufferGetPixelFormatType(&pixels) != kCVPixelFormatType_32BGRA {
            return;
        }
        // SAFETY: the buffer is locked for reading for exactly the span in
        // which its base address is dereferenced, and unlocked on every path.
        let encoded = unsafe {
            if CVPixelBufferLockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly) != 0 {
                return;
            }
            let width = CVPixelBufferGetWidth(&pixels);
            let height = CVPixelBufferGetHeight(&pixels);
            let stride = CVPixelBufferGetBytesPerRow(&pixels);
            let base = CVPixelBufferGetBaseAddress(&pixels) as *const u8;
            let encoded = if base.is_null() || stride < width * 4 {
                None
            } else {
                let data = std::slice::from_raw_parts(base, stride * height);
                let mut scratch = crate::shared::lock(&self.scratch);
                encode_bgra(
                    data,
                    width,
                    height,
                    stride,
                    decimation(width, height),
                    &mut scratch,
                )
            };
            CVPixelBufferUnlockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly);
            encoded
        };
        let Some((jpeg, width, height)) = encoded else {
            return;
        };
        let (width, height) = (width as u32, height as u32);

        self.last_kept_ns.store(pts_ns, Ordering::Relaxed);
        self.shared.push_video(
            self.generation,
            VideoFrame {
                pts_ns,
                duration_ns: FRAME_INTERVAL_NS,
                width,
                height,
                jpeg: jpeg.into(),
            },
        );
    }
}

fn cmtime_to_ns(value: i64, timescale: i32) -> Option<u64> {
    if value < 0 || timescale <= 0 {
        return None;
    }
    u64::try_from(value as u128 * 1_000_000_000 / timescale as u128).ok()
}

/// JPEG-encode a BGRA image whose rows are `stride` bytes apart, keeping
/// every `step`-th pixel of every `step`-th row. Returns the JPEG and the
/// encoded width and height.
pub(crate) fn encode_bgra(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    step: usize,
    scratch: &mut Vec<u8>,
) -> Option<(Vec<u8>, usize, usize)> {
    let row = width.checked_mul(4)?;
    if width == 0 || height == 0 || step == 0 {
        return None;
    }
    if stride < row || data.len() < stride * (height - 1) + row {
        return None;
    }
    let (out_width, out_height) = (width / step, height / step);
    if out_width == 0 || out_height == 0 {
        return None;
    }
    let (width16, height16) = (
        u16::try_from(out_width).ok()?,
        u16::try_from(out_height).ok()?,
    );

    let tight: &[u8] = if step == 1 && stride == row {
        &data[..row * height]
    } else {
        scratch.clear();
        scratch.reserve(out_width * out_height * 4);
        for y in 0..out_height {
            let line = &data[y * step * stride..y * step * stride + row];
            if step == 1 {
                scratch.extend_from_slice(line);
            } else {
                for pixel in line.as_chunks::<4>().0.iter().step_by(step).take(out_width) {
                    scratch.extend_from_slice(pixel);
                }
            }
        }
        scratch
    };

    let mut jpeg = Vec::with_capacity(48 * 1024);
    jpeg_encoder::Encoder::new(&mut jpeg, JPEG_QUALITY)
        .encode(tight, width16, height16, jpeg_encoder::ColorType::Bgra)
        .ok()?;
    Some((jpeg, out_width, out_height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmtime_conversion() {
        assert_eq!(cmtime_to_ns(1_500, 1_000), Some(1_500_000_000));
        assert_eq!(
            cmtime_to_ns(123_456_789_012, 1_000_000_000),
            Some(123_456_789_012)
        );
        // 600 is the classic video timescale.
        assert_eq!(
            cmtime_to_ns(600 * 3600 * 24 * 30, 600),
            Some(3600 * 24 * 30 * 1_000_000_000)
        );
        assert_eq!(cmtime_to_ns(-1, 600), None);
        assert_eq!(cmtime_to_ns(1, 0), None); // invalid CMTime
    }

    #[test]
    fn encodes_tight_and_padded_rows_identically() {
        let (w, h) = (16usize, 8usize);
        let pixel = |x: usize, y: usize| [(x * 16) as u8, (y * 32) as u8, 128u8, 255u8];
        let mut tight = Vec::new();
        let mut padded = Vec::new();
        let stride = w * 4 + 12;
        for y in 0..h {
            for x in 0..w {
                tight.extend_from_slice(&pixel(x, y));
                padded.extend_from_slice(&pixel(x, y));
            }
            padded.extend_from_slice(&[0xAA; 12]);
        }
        let mut scratch = Vec::new();
        let (a, aw, ah) = encode_bgra(&tight, w, h, w * 4, 1, &mut scratch).unwrap();
        let (b, bw, bh) = encode_bgra(&padded, w, h, stride, 1, &mut scratch).unwrap();
        assert_eq!(a, b);
        assert_eq!((aw, ah, bw, bh), (w, h, w, h));
        assert_eq!(&a[..2], &[0xFF, 0xD8], "JPEG SOI marker");
        assert_eq!(&a[a.len() - 2..], &[0xFF, 0xD9], "JPEG EOI marker");
    }

    #[test]
    fn decimation_keeps_every_nth_pixel() {
        // A 6x4 image decimated by 2 equals the 3x2 image of its even pixels.
        let (w, h) = (6usize, 4usize);
        let pixel = |x: usize, y: usize| [(x * 40) as u8, (y * 60) as u8, 7u8, 255u8];
        let mut full = Vec::new();
        let mut expected = Vec::new();
        for y in 0..h {
            for x in 0..w {
                full.extend_from_slice(&pixel(x, y));
                if x % 2 == 0 && y % 2 == 0 {
                    expected.extend_from_slice(&pixel(x, y));
                }
            }
        }
        let mut scratch = Vec::new();
        let (small, sw, sh) = encode_bgra(&full, w, h, w * 4, 2, &mut scratch).unwrap();
        let (reference, rw, rh) = encode_bgra(&expected, 3, 2, 12, 1, &mut scratch).unwrap();
        assert_eq!((sw, sh, rw, rh), (3, 2, 3, 2));
        assert_eq!(small, reference);
        assert_eq!(jpeg_dimensions(&small), Some((3, 2)));
    }

    #[test]
    fn frame_sizing() {
        assert_eq!(scaled_size(640, 480), None);
        assert_eq!(scaled_size(1920, 1080), Some((640, 360)));
        assert_eq!(scaled_size(1280, 720), Some((640, 360)));
        assert_eq!(scaled_size(3840, 2160), Some((640, 360)));
        assert_eq!(scaled_size(1080, 1920), Some((360, 640)));
        assert_eq!(scaled_size(1296, 972), Some((640, 480)));
        assert_eq!(scaled_size(0, 0), None);

        assert_eq!(decimation(640, 360), 1);
        assert_eq!(decimation(1280, 720), 2);
        assert_eq!(decimation(1920, 1080), 3);
        assert_eq!(decimation(3840, 2160), 6);
    }

    /// A BGRA pixel buffer wrapped in a sample buffer stamped `pts_ns`, the
    /// way a capture session would deliver it.
    fn sample_buffer(
        width: usize,
        height: usize,
        pts_ns: u64,
    ) -> (objc2_core_foundation::CFRetained<CMSampleBuffer>, usize) {
        use objc2_core_foundation::CFRetained;
        use objc2_core_media::{
            CMSampleTimingInfo, CMTime, CMTimeFlags, CMVideoFormatDescription,
            CMVideoFormatDescriptionCreateForImageBuffer,
        };
        use objc2_core_video::{CVPixelBuffer, CVPixelBufferCreate};
        use std::ptr::NonNull;

        unsafe {
            let mut raw: *mut CVPixelBuffer = std::ptr::null_mut();
            let status = CVPixelBufferCreate(
                None,
                width,
                height,
                kCVPixelFormatType_32BGRA,
                None,
                NonNull::from(&mut raw),
            );
            assert_eq!(status, 0, "CVPixelBufferCreate");
            let pixels = CFRetained::from_raw(NonNull::new(raw).unwrap());

            // Paint a gradient so the JPEG has real content.
            assert_eq!(
                CVPixelBufferLockBaseAddress(&pixels, CVPixelBufferLockFlags(0)),
                0
            );
            let stride = CVPixelBufferGetBytesPerRow(&pixels);
            let base = CVPixelBufferGetBaseAddress(&pixels) as *mut u8;
            let data = std::slice::from_raw_parts_mut(base, stride * height);
            for y in 0..height {
                for x in 0..width {
                    let px = &mut data[y * stride + x * 4..y * stride + x * 4 + 4];
                    px.copy_from_slice(&[
                        (x * 255 / width) as u8,
                        (y * 255 / height) as u8,
                        90,
                        255,
                    ]);
                }
            }
            CVPixelBufferUnlockBaseAddress(&pixels, CVPixelBufferLockFlags(0));

            let mut format: *const CMVideoFormatDescription = std::ptr::null();
            let status = CMVideoFormatDescriptionCreateForImageBuffer(
                None,
                &pixels,
                NonNull::from(&mut format),
            );
            assert_eq!(status, 0, "CMVideoFormatDescriptionCreateForImageBuffer");
            let format = CFRetained::from_raw(NonNull::new(format as *mut _).unwrap());

            let time = |ns: i64| CMTime {
                value: ns,
                timescale: 1_000_000_000,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            };
            let mut timing = CMSampleTimingInfo {
                duration: time(33_333_333),
                presentationTimeStamp: time(pts_ns as i64),
                decodeTimeStamp: CMTime {
                    value: 0,
                    timescale: 0,
                    flags: CMTimeFlags(0),
                    epoch: 0,
                },
            };
            let mut sample: *mut CMSampleBuffer = std::ptr::null_mut();
            let status = CMSampleBuffer::create_ready_with_image_buffer(
                None,
                &pixels,
                &format,
                NonNull::from(&mut timing),
                NonNull::from(&mut sample),
            );
            assert_eq!(status, 0, "CMSampleBufferCreateReadyWithImageBuffer");
            (CFRetained::from_raw(NonNull::new(sample).unwrap()), stride)
        }
    }

    /// (width, height) from a JPEG's SOF0 header.
    fn jpeg_dimensions(jpeg: &[u8]) -> Option<(u32, u32)> {
        let at = jpeg.windows(2).position(|w| w == [0xFF, 0xC0])?;
        let sof = jpeg.get(at + 5..at + 9)?;
        let height = u16::from_be_bytes([sof[0], sof[1]]) as u32;
        let width = u16::from_be_bytes([sof[2], sof[3]]) as u32;
        Some((width, height))
    }

    /// No camera needed: hand the real delegate real `CMSampleBuffer`s
    /// through Objective-C, exactly as AVFoundation would, and follow them
    /// all the way to a closed video segment.
    #[test]
    fn delegate_turns_sample_buffers_into_a_video_segment() {
        use crate::shared::Job;
        use crate::{CaptureState, Config};
        use objc2::runtime::NSObjectProtocol as _;
        use objc2::sel;

        const MS: u64 = 1_000_000;
        let (jobs_tx, jobs_rx) = std::sync::mpsc::channel();
        let shared = Shared::new("/nonexistent".into(), &Config::default(), jobs_tx);
        let generation = crate::shared::lock(&shared.video).turn_on().unwrap();

        let delegate = FrameDelegate::new(FrameSink {
            shared: shared.clone(),
            generation,
            last_kept_ns: AtomicU64::new(0),
            scratch: Mutex::new(Vec::new()),
        });
        assert!(
            delegate.respondsToSelector(sel!(captureOutput:didOutputSampleBuffer:fromConnection:))
        );

        // SAFETY: creating an output needs no device or permission.
        let output = unsafe { AVCaptureVideoDataOutput::new() };
        let deliver = |width: usize, height: usize, pts_ns: u64| {
            let (sample, stride) = sample_buffer(width, height, pts_ns);
            assert!(
                stride > width * 4,
                "expected padded rows, got stride {stride}"
            );
            // The connection argument is never touched by the delegate; any
            // object pointer stands in for it.
            let connection = Retained::as_ptr(&output) as *const AVCaptureConnection;
            // SAFETY: selector and argument types match the protocol method.
            let _: () = unsafe {
                msg_send![
                    &*delegate,
                    captureOutput: &**output,
                    didOutputSampleBuffer: &*sample,
                    fromConnection: connection
                ]
            };
        };

        // 318 px wide: Core Video pads rows, so the packed-copy path runs.
        let now = clock::uptime_ns();
        let t0 = now - 900 * MS;
        deliver(318, 240, t0);
        assert_eq!(crate::shared::lock(&shared.video).state, CaptureState::On);
        deliver(318, 240, t0 + 33 * MS); // 30 fps source: every other frame is dropped
        deliver(318, 240, t0 + 67 * MS);
        deliver(318, 240, t0 + 100 * MS);
        deliver(318, 240, t0 + 133 * MS);

        let (clip, closed) = crate::shared::lock(&shared.video).keystroke(t0 + 140 * MS);
        assert!(closed.is_none());
        assert_eq!(
            clip,
            Some(crate::ClipRef {
                segment: 1,
                offset_ms: 140
            })
        );

        deliver(318, 240, t0 + 200 * MS);
        assert!(
            jobs_rx.try_recv().is_err(),
            "still inside the debounce window"
        );
        deliver(318, 240, t0 + 400 * MS); // past keystroke + 250 ms: closes the segment
        // A timestamp from some other clock falls back to arrival time
        // instead of poisoning the timeline.
        deliver(318, 240, 12_345);

        let Ok(Job::Video(closed)) = jobs_rx.try_recv() else {
            panic!("expected a closed video segment");
        };
        assert_eq!(closed.id, 1);
        assert_eq!(closed.start_ns, t0);
        assert_eq!(closed.end_ns, t0 + 390 * MS);
        let pts: Vec<u64> = closed.chunks.iter().map(|f| (f.pts_ns - t0) / MS).collect();
        assert_eq!(
            pts,
            vec![0, 67, 133, 200],
            "throttled to ~15 fps, trimmed at the deadline"
        );
        for frame in &closed.chunks {
            assert_eq!((frame.width, frame.height), (318, 240));
            assert_eq!(&frame.jpeg[..2], &[0xFF, 0xD8]);
            assert_eq!(&frame.jpeg[frame.jpeg.len() - 2..], &[0xFF, 0xD9]);
            assert_eq!(jpeg_dimensions(&frame.jpeg), Some((318, 240)));
            assert!(
                frame.jpeg.len() > 600,
                "gradient should not compress to nothing"
            );
        }

        // Optionally leave a frame behind for inspection with external tools.
        if let Ok(dir) = std::env::var("HTE_MEDIA_TEST_DUMP") {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                std::path::Path::new(&dir).join("frame.jpg"),
                &closed.chunks[0].jpeg[..],
            )
            .unwrap();
        }

        // Frames from a session that has since been turned off are ignored.
        crate::shared::lock(&shared.video).turn_off();
        deliver(318, 240, clock::uptime_ns());
        assert_eq!(crate::shared::lock(&shared.video).state, CaptureState::Off);
    }

    #[test]
    fn rejects_inconsistent_geometry() {
        let mut scratch = Vec::new();
        assert!(encode_bgra(&[0; 16], 4, 2, 16, 1, &mut scratch).is_none()); // too short
        assert!(encode_bgra(&[0; 64], 4, 2, 8, 1, &mut scratch).is_none()); // stride < row
        assert!(encode_bgra(&[], 0, 0, 0, 1, &mut scratch).is_none());
        assert!(encode_bgra(&[0; 32], 4, 2, 16, 0, &mut scratch).is_none()); // step 0
        assert!(encode_bgra(&[0; 32], 4, 2, 16, 5, &mut scratch).is_none()); // decimated away
    }
}
