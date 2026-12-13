// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The backend contract (crate `contract`) against the fake backends. Real devices run the same
//! checks in the `media_check` example (a manual check).

use std::sync::Arc;

use harmony_media::fake::{FakeAudio, FakeVideo};
use harmony_media::frame::tone_frequency;
use harmony_media::{CameraBackend, ScreenBackend, ScreenOptions, contract};

#[test]
fn the_fake_microphone_passes_the_audio_input_contract() {
    let samples = contract::audio_input(&FakeAudio::tone(440.0), 0.3);
    let f = tone_frequency(&samples);
    assert!((f - 440.0).abs() < 10.0, "a 440 Hz tone, got {f}");
}

#[test]
fn the_fake_speakers_pass_the_audio_output_contract() {
    let audio = FakeAudio::tone(0.0);
    contract::audio_output(&audio, 0.3, |buf| buf.fill(7));
    assert!(audio.played().iter().all(|&s| s == 7));
    assert!(audio.played().len() >= 30 * 480);
}

#[tokio::test]
async fn the_fake_camera_and_screen_pass_the_video_contract() {
    let camera = Arc::new(FakeVideo::new(320, 180, 30));
    let c = camera.clone();
    let last = contract::video(move |sink| CameraBackend::open(&*c, None, sink), 5).await;
    assert_eq!((last.width, last.height), (320, 180));
    // Bars from dark (left) to bright (right).
    assert!(last.mean_luma(0, 0, 40, 100) < last.mean_luma(280, 0, 320, 100));
    let screen = Arc::new(FakeVideo::new(640, 360, 60));
    let s = screen.clone();
    let last = contract::video(
        move |sink| ScreenBackend::open(&*s, ScreenOptions::default(), sink),
        5,
    )
    .await;
    assert_eq!((last.width, last.height), (640, 360));
}
