// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The native codecs: a tone through Opus and the test pattern through VP8 come out recognisable.
#![cfg(any(target_os = "linux", windows))]

use harmony_media::frame::{AudioFrame, VideoFrame, tone_frequency};

#[test]
fn opus_keeps_a_tone_and_conceals_a_lost_packet() {
    let codecs = harmony_media::codec::native().unwrap();
    let mut enc = codecs.opus_encoder(32_000).unwrap();
    let mut dec = codecs.opus_decoder().unwrap();
    let mut phase = 0.0;
    let mut out = Vec::new();
    for _ in 0..50 {
        let mut pcm = AudioFrame::tone(440.0, &mut phase).samples;
        pcm.extend(AudioFrame::tone(440.0, &mut phase).samples);
        let packet = enc.encode(&pcm).unwrap();
        assert!(
            !packet.is_empty() && packet.len() < 200,
            "CBR 32 kbit/s: ~80 bytes"
        );
        out.extend(dec.decode(Some(&packet), false).unwrap());
    }
    assert_eq!(out.len(), 50 * 960);
    let f = tone_frequency(&out[48_000 / 2..]);
    assert!((f - 440.0).abs() < 15.0, "440 Hz after Opus, got {f}");
    assert_eq!(
        dec.decode(None, false).unwrap().len(),
        960,
        "PLC fills 20 ms"
    );
}

#[test]
fn vp8_keeps_the_test_pattern_and_makes_keyframes_on_request() {
    let codecs = harmony_media::codec::native().unwrap();
    let mut enc = codecs.vp8_encoder(320, 180, 30, 300_000).unwrap();
    let mut dec = codecs.vp8_decoder().unwrap();
    let mut decoded = Vec::new();
    let mut keys = Vec::new();
    for n in 0..30 {
        let frame = VideoFrame::test_pattern(320, 180, n);
        for e in enc.encode(&frame, n == 20).unwrap() {
            keys.push((n, e.keyframe));
            decoded.extend(dec.decode(&e.data).unwrap());
        }
    }
    assert_eq!(keys[0], (0, true), "the first frame is a keyframe");
    assert!(keys.contains(&(20, true)), "a forced keyframe: {keys:?}");
    assert!(keys.iter().filter(|(_, k)| *k).count() <= 3);
    let last = decoded.last().unwrap();
    assert_eq!((last.width, last.height), (320, 180));
    // Bar 0 is luma 16, bar 7 is 219.
    let dark = last.mean_luma(4, 10, 36, 140);
    let bright = last.mean_luma(284, 10, 316, 140);
    assert!(
        (dark - 16.0).abs() < 12.0 && (bright - 219.0).abs() < 12.0,
        "{dark} {bright}"
    );
    assert!(
        enc.encode(&VideoFrame::test_pattern(160, 90, 0), false)
            .is_err()
    );
}

#[test]
fn audio_processing_keeps_speech_level_audio_flowing() {
    // AEC + AGC on, NS off (it would fade a pure tone): the tone still comes through.
    let mut apm = harmony_media::apm::Apm::new(harmony_media::AudioProcessing {
        noise_suppress: false,
        ..harmony_media::AudioProcessing::default()
    });
    let mut phase = 0.0;
    let mut out = Vec::new();
    for _ in 0..100 {
        apm.process_render(&harmony_media::AudioFrame::silence().samples);
        let mut f = AudioFrame::tone(440.0, &mut phase).samples;
        apm.process_capture(&mut f);
        out.extend(f);
    }
    let f = tone_frequency(&out[24_000..]);
    assert!(
        (f - 440.0).abs() < 15.0,
        "the tone survives the processing, got {f}"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn portal_frames_convert_to_i420() {
    use harmony_media::linux::portal::to_i420;
    use pipewire::spa::param::video::VideoFormat;
    // 5x3 BGRx, a stride with padding: cropped to 4x2; white left half, black right half.
    let (w, h, stride) = (5u32, 3u32, 24usize);
    let mut data = vec![0u8; stride * h as usize];
    for r in 0..h as usize {
        for c in 0..2 {
            data[r * stride + c * 4..][..3].copy_from_slice(&[255, 255, 255]);
        }
    }
    let s = i32::try_from(stride).unwrap();
    let f = to_i420(VideoFormat::BGRx, &data, s, w, h).unwrap();
    assert_eq!((f.width, f.height, f.y.len(), f.u.len()), (4, 2, 8, 2));
    assert_eq!(&f.y[..4], &[235, 235, 16, 16]);
    assert_eq!((f.u[0], f.v[0]), (128, 128));
    assert!(to_i420(VideoFormat::BGRx, &data[..10], s, w, h).is_none());
}

/// I420 with an odd height: the chroma planes sit after the full-height Y plane.
#[test]
#[cfg(target_os = "linux")]
fn portal_i420_odd_height_and_separate_planes() {
    use harmony_media::linux::portal::{to_i420, to_i420_planes};
    use pipewire::spa::param::video::VideoFormat;
    // 4x3: Y 4x3 (stride 4), U and V 2x2 (stride 2), the Y plane filled with 10, U 20, V 30.
    let mut data = vec![10u8; 12];
    data.extend([20; 4]);
    data.extend([30; 4]);
    let f = to_i420(VideoFormat::I420, &data, 4, 4, 3).unwrap();
    assert_eq!((f.width, f.height), (4, 2));
    assert!(f.y.iter().all(|&v| v == 10));
    assert!(f.u.iter().all(|&v| v == 20), "u {:?}", f.u);
    assert!(f.v.iter().all(|&v| v == 30), "v {:?}", f.v);
    // The same frame in three buffers (the strides differ from the contiguous layout).
    let (y, u, v) = (vec![10u8; 3 * 8], vec![20u8; 2 * 4], vec![30u8; 2 * 4]);
    let f = to_i420_planes(VideoFormat::I420, &[(&y, 8), (&u, 4), (&v, 4)], 4, 3).unwrap();
    assert!(f.y.iter().all(|&v| v == 10) && f.u.iter().all(|&v| v == 20));
    assert!(f.v.iter().all(|&v| v == 30));
    // A buffer too short for its plane gives no frame.
    assert!(to_i420_planes(VideoFormat::I420, &[(&y, 8), (&u[..1], 4), (&v, 4)], 4, 3).is_none());
}

/// A stride narrower than the picture would read outside a row (and abort in the C callback).
#[test]
#[cfg(target_os = "linux")]
fn portal_frames_with_a_too_small_stride_are_refused() {
    use harmony_media::linux::portal::to_i420;
    use pipewire::spa::param::video::VideoFormat;
    let data = vec![0u8; 4096];
    for format in [VideoFormat::I420, VideoFormat::BGRx, VideoFormat::YUY2] {
        assert!(to_i420(format, &data, 3, 16, 8).is_none(), "{format:?}");
    }
}

/// `ScreenOptions::fps` reaches the format `PipeWire` is asked for; frames above it are dropped.
#[test]
#[cfg(target_os = "linux")]
fn portal_asks_for_the_screen_frame_rate_and_limits_frames() {
    use harmony_media::linux::portal::{FrameLimiter, requested_fps};
    assert_eq!(requested_fps(60), 60);
    assert_eq!(requested_fps(30), 30);
    let mut l = FrameLimiter::new(30);
    let t0 = std::time::Instant::now();
    let kept = (0..120)
        .filter(|i| l.admit(t0 + std::time::Duration::from_millis(i * 8)))
        .count();
    // 120 frames at 125 fps over ~0.96 s: about 30 kept.
    assert!((28..=33).contains(&kept), "{kept}");
}

/// A source at exactly the nominal rate jitters: none of its frames may be dropped.
#[test]
#[cfg(target_os = "linux")]
fn the_frame_limiter_keeps_a_jittery_source_at_the_nominal_rate() {
    use harmony_media::linux::portal::FrameLimiter;
    let mut l = FrameLimiter::new(30);
    let t0 = std::time::Instant::now();
    let jitter = [-7i64, 6, 0, -5, 7, -3, 4, -6, 2, 5];
    let kept = (0..90_i64)
        .filter(|&i| {
            let ms = (i * 1000 / 30 + jitter[usize::try_from(i).unwrap() % 10]).max(0);
            l.admit(t0 + std::time::Duration::from_millis(u64::try_from(ms).unwrap()))
        })
        .count();
    assert_eq!(kept, 90);
    // After a stall it carries on at the rate instead of bursting to catch up.
    let late = t0 + std::time::Duration::from_secs(10);
    let burst = (0..10)
        .filter(|i| l.admit(late + std::time::Duration::from_millis(i * 5)))
        .count();
    assert!(burst <= 2, "{burst}");
}
