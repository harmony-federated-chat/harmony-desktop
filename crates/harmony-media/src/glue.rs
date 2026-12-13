// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Wires a [`MediaEngine`] to a `ChatClient`: the media factory for `voice_join`, and a task
//! that passes the engine's events to core (renegotiation, connection state, key catch-up) and
//! the rest to the application.

use std::sync::Arc;

use harmony_client::chat::{
    ChatClient, ChatError, ClientStorage, JoinInfo, MediaFactory, PeerMedia,
};
use harmony_client::gateway::transport::BoxFuture;

use crate::engine::{EngineConfig, EngineEvent, MediaEngine};

/// Called with each new engine (keep it for mute, camera and screen share).
pub type OnEngine = Arc<dyn Fn(&JoinInfo, MediaEngine) + Send + Sync>;
/// Called with the engine's events for the application.
pub type OnEvent = Arc<dyn Fn(EngineEvent) + Send + Sync>;

/// The media factory for `ChatClient::voice_join`: each join (and core's automatic rejoin after
/// a move or a lost connection) starts a new engine with `config`, hands it to `on_engine`, and
/// spawns the event task, which calls `on_event` with every event core does not consume
/// ([`EngineEvent::Video`], [`EngineEvent::Level`]; state changes are passed on too).
pub fn factory<S: ClientStorage>(
    client: ChatClient<S>,
    config: EngineConfig,
    on_engine: OnEngine,
    on_event: OnEvent,
) -> MediaFactory {
    Arc::new(move |join: JoinInfo| {
        let (client, config) = (client.clone(), config.clone());
        let (on_engine, on_event) = (on_engine.clone(), on_event.clone());
        Box::pin(async move {
            let channel = join.state.channel_id.clone();
            let (c, ch) = (client.clone(), channel.clone());
            let (engine, mut events) = MediaEngine::start(
                config,
                &join.state.connection_id,
                Arc::new(move || c.voice_tracks(&ch)),
            )
            .map_err(|e| ChatError::Transport(format!("media engine: {e}")))?;
            // The join's STUN/TURN servers; core hands over fresh credentials before these
            // expire (`set_ice_servers` again).
            engine.set_ice_servers(join.ice_servers.clone());
            on_engine(&join, engine.clone());
            tokio::spawn(async move {
                while let Some(e) = events.recv().await {
                    match &e {
                        EngineEvent::NegotiationNeeded => {
                            client.voice_negotiation_needed(&channel).await;
                            continue;
                        }
                        EngineEvent::CatchUp => {
                            if let Err(err) = client.voice_media_catch_up(&channel).await {
                                tracing::warn!("media key catch-up: {err}");
                            }
                            continue;
                        }
                        EngineEvent::State(s) => client.voice_media_state(&channel, *s).await,
                        _ => {}
                    }
                    on_event(e);
                }
            });
            Ok(Arc::new(engine) as Arc<dyn PeerMedia>)
        }) as BoxFuture<'static, _>
    })
}
