// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The manual check of the real Linux backends: runs the backend contract on the microphone,
//! the speakers, the camera portal and the screen-cast portal, and plays back what the
//! microphone heard. `cargo run -p harmony-media --example media_check [audio|camera|screen]`.

use std::sync::{Arc, Mutex};

use harmony_media::contract;
use harmony_media::cpal_audio::CpalAudio;
use harmony_media::{AudioBackend, CameraBackend, ScreenBackend, ScreenOptions};

#[cfg(any(target_os = "linux", windows))]
#[tokio::main]
async fn main() {
    let what: Vec<String> = std::env::args().skip(1).collect();
    let all = what.is_empty();
    let wants = |w: &str| all || what.iter().any(|x| x == w);
    if wants("audio") {
        let audio = CpalAudio;
        println!("inputs: {:?}", audio.inputs());
        println!("outputs: {:?}", audio.outputs());
        println!("Speak for 3 seconds...");
        let heard = contract::audio_input(&audio, 3.0);
        let peak = heard.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        println!("microphone ok: {} samples, peak {peak}", heard.len());
        println!("Playing it back...");
        let heard = Arc::new(Mutex::new(heard.into_iter()));
        contract::audio_output(&audio, 3.0, move |buf| {
            let mut it = heard.lock().unwrap();
            for s in buf.iter_mut() {
                *s = it.next().unwrap_or(0);
            }
        });
        println!("speakers ok");
    }
    if wants("camera") {
        #[cfg(target_os = "linux")]
        let cam = Arc::new(harmony_media::linux::portal::PortalCamera);
        #[cfg(windows)]
        let cam = Arc::new(harmony_media::windows::camera::MfCamera);
        let f = contract::video(move |sink| cam.open(None, sink), 30).await;
        println!(
            "camera ok: {}x{}, mean luma {:.0}",
            f.width,
            f.height,
            f.mean_luma(0, 0, f.width, f.height)
        );
    }
    if wants("screen") {
        #[cfg(target_os = "linux")]
        let screen = Arc::new(harmony_media::linux::portal::PortalScreen);
        #[cfg(windows)]
        let screen = Arc::new(harmony_media::windows::screen::WgcScreen);
        let f = contract::video(move |sink| screen.open(ScreenOptions::default(), sink), 30).await;
        println!(
            "screen ok: {}x{}, mean luma {:.0}",
            f.width,
            f.height,
            f.mean_luma(0, 0, f.width, f.height)
        );
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}
