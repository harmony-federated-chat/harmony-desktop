// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! System audio for a screen share (`screen_audio`): a PipeWire capture stream on the monitor of
//! the default output (`stream.capture.sink`), asked for 48 kHz mono signed 16-bit so PipeWire's
//! adapter does the conversion. It connects to the user's PipeWire daemon directly: the
//! ScreenCast portal hands out no audio. (In a Flatpak this needs the PipeWire socket.)

use std::sync::Arc;

use pipewire as pw;
use pw::spa;

use crate::backend::{AudioSink, MediaError, Stream};
use crate::frame::{AudioFrame, FRAME_SAMPLES};

/// Stops the capture thread's main loop and joins it.
struct Capture {
    quit: Option<pw::channel::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(q) = self.quit.take() {
            let _ = q.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts capturing what the default output plays into `sink`.
///
/// # Errors
///
/// No PipeWire daemon, or the stream cannot be created.
pub fn open(sink: AudioSink) -> Result<Stream, MediaError> {
    let (quit_tx, quit_rx) = pw::channel::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), MediaError>>();
    let thread = std::thread::spawn(move || {
        if let Err(e) = run(&sink, quit_rx, &ready_tx) {
            let _ = ready_tx.send(Err(MediaError::Failed(e.to_string())));
        }
    });
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Stream::new(Capture {
            quit: Some(quit_tx),
            thread: Some(thread),
        })),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(MediaError::Failed("audio capture thread died".into())),
    }
}

/// No RT_PROCESS: `process` then runs on this thread's loop, not on PipeWire's realtime data
/// thread, so the sink (echo cancellation, Opus, SFrame, a contended mutex) cannot stall the
/// graph and glitch the user's own playback.
fn stream_flags() -> pw::stream::StreamFlags {
    pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS
}

fn run(
    sink: &AudioSink,
    quit: pw::channel::Receiver<()>,
    ready: &std::sync::mpsc::Sender<Result<(), MediaError>>,
) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let ml = mainloop.clone();
    let _quit = quit.attach(mainloop.loop_(), move |()| ml.quit());
    let stream = pw::stream::StreamBox::new(
        &core,
        "harmony-screen-audio",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
            *pw::keys::STREAM_CAPTURE_SINK => "true",
        },
    )?;
    let sink = Arc::clone(sink);
    let _listener = stream
        .add_local_listener_with_user_data(Vec::<i16>::new())
        .process(move |stream, pending| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let (size, offset) = {
                let c = data.chunk();
                (c.size() as usize, c.offset() as usize)
            };
            let Some(bytes) = data.data().and_then(|b| b.get(offset..offset + size)) else {
                return;
            };
            pending.extend(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b)),
            );
            while pending.len() >= FRAME_SAMPLES {
                let samples: Vec<i16> = pending.drain(..FRAME_SAMPLES).collect();
                sink(AudioFrame { samples });
            }
        })
        .register()?;
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::S16LE);
    info.set_rate(48_000);
    info.set_channels(1);
    let obj = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    let values = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .expect("the format pod serialises")
    .0
    .into_inner();
    let mut params = [spa::pod::Pod::from_bytes(&values).expect("a valid pod")];
    stream.connect(
        spa::utils::Direction::Input,
        None,
        stream_flags(),
        &mut params,
    )?;
    let _ = ready.send(Ok(()));
    mainloop.run();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sink_does_not_run_on_pipewires_realtime_thread() {
        assert!(!stream_flags().contains(pw::stream::StreamFlags::RT_PROCESS));
    }
}
