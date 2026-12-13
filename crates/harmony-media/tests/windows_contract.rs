// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The backend contract (crate `contract`) against the Windows backends: WASAPI through cpal
//! (microphone, speakers, loopback), Media Foundation (camera) and Windows.Graphics.Capture
//! (screen). A test whose device the machine lacks says so and passes: a CI runner or a Wine
//! prefix has no camera, and often no audio device or GPU. With the device present (a real
//! Windows machine) it runs the same checks as the fakes.

#![cfg(windows)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harmony_media::cpal_audio::CpalAudio;
use harmony_media::windows::camera::MfCamera;
use harmony_media::windows::screen::WgcScreen;
use harmony_media::{
    AudioBackend, CameraBackend, MediaError, ScreenBackend, ScreenOptions, ScreenSource, contract,
};

fn skipped(what: &str) {
    println!("skipped: {what}");
}

#[test]
fn the_default_speakers_pass_the_audio_output_contract() {
    let audio = CpalAudio;
    println!("outputs: {:?}", audio.outputs());
    if audio.outputs().is_empty() {
        return skipped("no audio output device");
    }
    contract::audio_output(&audio, 0.5, |buf| buf.fill(0));
}

#[test]
fn the_default_microphone_passes_the_audio_input_contract() {
    let audio = CpalAudio;
    println!("inputs: {:?}", audio.inputs());
    if audio.inputs().is_empty() {
        return skipped("no audio input device");
    }
    let samples = contract::audio_input(&audio, 0.5);
    assert!(samples.len() >= 480);
}

#[test]
fn loopback_delivers_10_ms_frames_of_what_the_speakers_play() {
    let audio = CpalAudio;
    if audio.outputs().is_empty() {
        return skipped("no audio output device");
    }
    // Play a tone so there is something to capture, then capture it through the screen share's
    // system audio.
    let phase = Arc::new(Mutex::new(0.0f64));
    let p = phase.clone();
    let _playing = audio
        .open_output(
            None,
            Arc::new(move |buf: &mut [i16]| {
                let mut ph = p.lock().unwrap();
                let f = harmony_media::AudioFrame::tone(440.0, &mut ph);
                buf.copy_from_slice(&f.samples);
            }),
        )
        .expect("the default output opens");
    let frames = Arc::new(Mutex::new(Vec::<i16>::new()));
    let f = frames.clone();
    let loopback = WgcScreen
        .open_audio(Arc::new(move |frame| {
            assert_eq!(frame.samples.len(), 480, "10 ms of 48 kHz mono");
            f.lock().unwrap().extend_from_slice(&frame.samples);
        }))
        .expect("loopback of the default output opens");
    let end = Instant::now() + Duration::from_secs(5);
    while frames.lock().unwrap().len() < 480 * 20 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(loopback);
    assert!(
        frames.lock().unwrap().len() >= 480 * 20,
        "loopback gave only {} samples in 5 s",
        frames.lock().unwrap().len()
    );
}

#[tokio::test]
async fn cameras_are_listed_and_a_present_one_passes_the_video_contract() {
    let cams = MfCamera
        .list()
        .await
        .expect("listing cameras does not fail");
    println!("cameras: {cams:?}");
    if cams.is_empty() {
        let e = MfCamera.open(None, Arc::new(|_| {})).await.unwrap_err();
        assert!(
            matches!(e, MediaError::NoDevice(_)),
            "no camera: NoDevice, got {e:?}"
        );
        return skipped("no camera");
    }
    let last = contract::video(|sink| MfCamera.open(None, sink), 10).await;
    assert!(last.width <= 1280 && last.height <= 720);
    let e = MfCamera
        .open(Some("no such camera".into()), Arc::new(|_| {}))
        .await
        .unwrap_err();
    assert!(matches!(e, MediaError::NoDevice(_)));
}

#[tokio::test]
async fn the_primary_monitor_passes_the_video_contract() {
    let options = ScreenOptions {
        source: ScreenSource::Monitor,
        ..ScreenOptions::default()
    };
    let started = WgcScreen.open(options, Arc::new(|_| {})).await;
    match started {
        Ok(stream) => drop(stream),
        // No desktop session, no GPU, or Windows.Graphics.Capture missing (Wine).
        Err(e) => return skipped(&format!("screen capture unavailable here: {e}")),
    }
    let last = contract::video(|sink| WgcScreen.open(options, sink), 10).await;
    assert!(last.width >= 2 && last.height >= 2);
}
