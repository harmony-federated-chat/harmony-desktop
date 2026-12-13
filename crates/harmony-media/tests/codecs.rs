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
