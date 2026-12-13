// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! A TURN client (RFC 8656), sans I/O: one allocation on one server, with long-term
//! credentials, refreshes, channel bindings per peer (they install the permission too), Send
//! indications until a channel is bound. The caller moves its messages ([`TurnClient::poll`])
//! to the server over UDP, TCP or TLS and feeds back what the server sends
//! ([`TurnClient::handle`]). str0m has no TURN client; this one is small enough to own.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use crate::stun::{self, Builder, Class, Message, TransId};

/// What the allocation tells its owner.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TurnEvent {
    /// The allocation is up: the relayed address peers send to.
    Allocated(SocketAddr),
    /// Data a peer sent to the relayed address.
    Data(SocketAddr, Vec<u8>),
    /// The allocation failed or expired; the client is done.
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Req {
    Allocate,
    Refresh,
    Bind(SocketAddr),
}

struct Pending {
    req: Req,
    msg: Vec<u8>,
    sent: Instant,
    tries: u32,
}

struct Channel {
    number: u16,
    bound: bool,
    /// When to bind again (bindings last 10 minutes, permissions 5).
    renew: Instant,
}

/// Retransmissions over UDP: 500 ms, doubling, 6 tries (RFC 8489 §6.2.1, shortened).
const RTO: Duration = Duration::from_millis(500);
const TRIES: u32 = 6;
/// Over TCP and TLS a request without an answer for this long has failed.
const RELIABLE_TIMEOUT: Duration = Duration::from_secs(10);
const PERMISSION_RENEW: Duration = Duration::from_secs(240);

pub(crate) struct TurnClient {
    username: String,
    password: String,
    realm: String,
    nonce: String,
    key: Option<[u8; 16]>,
    /// TCP or TLS: no retransmissions, ChannelData padded to 4 bytes.
    reliable: bool,
    relay: Option<SocketAddr>,
    refresh_at: Option<Instant>,
    pending: HashMap<TransId, Pending>,
    channels: HashMap<SocketAddr, Channel>,
    peers: HashMap<u16, SocketAddr>,
    next_channel: u16,
    out: VecDeque<Vec<u8>>,
    events: VecDeque<TurnEvent>,
    done: bool,
}

impl TurnClient {
    /// Starts an allocation (its first request is waiting in [`poll`](Self::poll)).
    pub(crate) fn new(username: &str, password: &str, reliable: bool, now: Instant) -> Self {
        let mut c = Self {
            username: username.to_owned(),
            password: password.to_owned(),
            realm: String::new(),
            nonce: String::new(),
            key: None,
            reliable,
            relay: None,
            refresh_at: None,
            pending: HashMap::new(),
            channels: HashMap::new(),
            peers: HashMap::new(),
            next_channel: 0x4000,
            out: VecDeque::new(),
            events: VecDeque::new(),
            done: false,
        };
        c.request(Req::Allocate, now);
        c
    }

    /// The relayed address, once allocated.
    pub(crate) fn relay(&self) -> Option<SocketAddr> {
        self.relay
    }

    #[cfg(test)]
    pub(crate) fn is_done(&self) -> bool {
        self.done
    }

    /// The next message for the server.
    pub(crate) fn poll(&mut self) -> Option<Vec<u8>> {
        self.out.pop_front()
    }

    pub(crate) fn event(&mut self) -> Option<TurnEvent> {
        self.events.pop_front()
    }

    fn fail(&mut self, why: String) {
        if !self.done {
            self.done = true;
            self.pending.clear();
            self.events.push_back(TurnEvent::Failed(why));
        }
    }

    fn request(&mut self, req: Req, now: Instant) {
        let tid = stun::trans_id();
        let mut b = match req {
            Req::Allocate => Builder::new(stun::ALLOCATE, Class::Request, tid)
                // UDP towards the peers.
                .attr(stun::REQUESTED_TRANSPORT, &[17, 0, 0, 0]),
            Req::Refresh => {
                Builder::new(stun::REFRESH, Class::Request, tid).u32(stun::LIFETIME, 600)
            }
            Req::Bind(peer) => {
                let n = self.channels.get(&peer).map_or(0, |c| c.number);
                let [hi, lo] = n.to_be_bytes();
                Builder::new(stun::CHANNEL_BIND, Class::Request, tid)
                    .attr(stun::CHANNEL_NUMBER, &[hi, lo, 0, 0])
                    .addr(stun::XOR_PEER_ADDRESS, peer)
            }
        };
        if let Some(key) = self.key {
            b = b
                .attr(stun::USERNAME, self.username.as_bytes())
                .attr(stun::REALM, self.realm.as_bytes())
                .attr(stun::NONCE, self.nonce.as_bytes());
            let msg = b.finish(Some(&key));
            self.send(tid, req, msg, now);
        } else {
            let msg = b.finish(None);
            self.send(tid, req, msg, now);
        }
    }

    fn send(&mut self, tid: TransId, req: Req, msg: Vec<u8>, now: Instant) {
        self.out.push_back(msg.clone());
        self.pending.insert(
            tid,
            Pending {
                req,
                msg,
                sent: now,
                tries: 1,
            },
        );
    }

    /// Sends `data` to `peer` through the relay: ChannelData once the peer's channel is
    /// bound, a Send indication before (binding it on first use).
    pub(crate) fn send_to(&mut self, peer: SocketAddr, data: &[u8], now: Instant) {
        if self.done || self.relay.is_none() {
            return;
        }
        if !self.channels.contains_key(&peer) {
            if self.next_channel > 0x7FFF {
                return;
            }
            let number = self.next_channel;
            self.next_channel += 1;
            self.peers.insert(number, peer);
            self.channels.insert(
                peer,
                Channel {
                    number,
                    bound: false,
                    renew: now + PERMISSION_RENEW,
                },
            );
            self.request(Req::Bind(peer), now);
        }
        let ch = &self.channels[&peer];
        if ch.bound {
            let len = u16::try_from(data.len()).unwrap_or(0);
            let mut m = Vec::with_capacity(data.len() + 7);
            m.extend_from_slice(&ch.number.to_be_bytes());
            m.extend_from_slice(&len.to_be_bytes());
            m.extend_from_slice(data);
            if self.reliable {
                while !m.len().is_multiple_of(4) {
                    m.push(0);
                }
            }
            self.out.push_back(m);
        } else {
            let m = Builder::new(stun::SEND, Class::Indication, stun::trans_id())
                .addr(stun::XOR_PEER_ADDRESS, peer)
                .attr(stun::DATA_ATTR, data)
                .finish(None);
            self.out.push_back(m);
        }
    }

    /// A message from the server (one STUN message or ChannelData).
    pub(crate) fn handle(&mut self, msg: &[u8], now: Instant) {
        if self.done {
            return;
        }
        if let Some(&first) = msg.first()
            && (0x40..0x80).contains(&first)
            && msg.len() >= 4
        {
            let number = u16::from_be_bytes([msg[0], msg[1]]);
            let len = usize::from(u16::from_be_bytes([msg[2], msg[3]]));
            if let (Some(&peer), Some(data)) = (self.peers.get(&number), msg.get(4..4 + len)) {
                self.events.push_back(TurnEvent::Data(peer, data.to_vec()));
            }
            return;
        }
        let Some(m) = Message::parse(msg) else { return };
        if m.class == Class::Indication {
            if m.method == stun::DATA
                && let (Some(peer), Some(data)) =
                    (m.addr(stun::XOR_PEER_ADDRESS), m.get(stun::DATA_ATTR))
            {
                self.events.push_back(TurnEvent::Data(peer, data.to_vec()));
            }
            return;
        }
        let Some(p) = self.pending.remove(&m.tid) else {
            return;
        };
        if m.class == Class::Error {
            let code = m.error_code().unwrap_or(0);
            // 401 to the first, unauthenticated request; 438: the nonce went stale.
            let challenge = (code == 401 && self.key.is_none()) || code == 438;
            if let (true, Some(nonce)) = (challenge, m.text(stun::NONCE)) {
                if let Some(realm) = m.text(stun::REALM) {
                    self.realm = realm;
                }
                self.nonce = nonce;
                self.key = Some(stun::long_term_key(
                    &self.username,
                    &self.realm,
                    &self.password,
                ));
                self.request(p.req, now);
                return;
            }
            match p.req {
                Req::Allocate | Req::Refresh => self.fail(format!("{:?}: error {code}", p.req)),
                Req::Bind(peer) => {
                    // Try again on the next packet to this peer.
                    if let Some(c) = self.channels.remove(&peer) {
                        self.peers.remove(&c.number);
                    }
                }
            }
            return;
        }
        if let Some(key) = self.key
            && !m.verify(&key)
        {
            tracing::debug!("TURN response without valid integrity, ignored");
            self.pending.insert(m.tid, p);
            return;
        }
        let lifetime = Duration::from_secs(u64::from(m.u32(stun::LIFETIME).unwrap_or(600)));
        let refresh = now
            + lifetime
                .saturating_sub(Duration::from_secs(60))
                .max(lifetime / 2);
        match p.req {
            Req::Allocate => {
                let Some(relay) = m.addr(stun::XOR_RELAYED_ADDRESS) else {
                    self.fail("allocation without a relayed address".into());
                    return;
                };
                self.relay = Some(relay);
                self.refresh_at = Some(refresh);
                self.events.push_back(TurnEvent::Allocated(relay));
            }
            Req::Refresh => self.refresh_at = Some(refresh),
            Req::Bind(peer) => {
                if let Some(c) = self.channels.get_mut(&peer) {
                    c.bound = true;
                    c.renew = now + PERMISSION_RENEW;
                }
            }
        }
    }

    /// When [`timeout`](Self::timeout) wants to run next.
    pub(crate) fn next_timeout(&self) -> Option<Instant> {
        if self.done {
            return None;
        }
        let retry = self.pending.values().map(|p| {
            if self.reliable {
                p.sent + RELIABLE_TIMEOUT
            } else {
                p.sent + RTO * (1 << (p.tries - 1))
            }
        });
        let renew = self.channels.values().filter(|c| c.bound).map(|c| c.renew);
        retry.chain(renew).chain(self.refresh_at).min()
    }

    /// Retransmits, refreshes the allocation and the channels.
    pub(crate) fn timeout(&mut self, now: Instant) {
        if self.done {
            return;
        }
        let mut failed = None;
        for p in self.pending.values_mut() {
            let due = if self.reliable {
                p.sent + RELIABLE_TIMEOUT
            } else {
                p.sent + RTO * (1 << (p.tries - 1))
            };
            if now < due {
                continue;
            }
            if self.reliable || p.tries >= TRIES {
                failed = Some(p.req);
            } else {
                p.tries += 1;
                p.sent = now;
                self.out.push_back(p.msg.clone());
            }
        }
        if let Some(req) = failed {
            self.pending.retain(|_, p| p.req != req);
            match req {
                Req::Allocate | Req::Refresh => {
                    self.fail(format!("{req:?}: no answer from the TURN server"));
                    return;
                }
                Req::Bind(peer) => {
                    if let Some(c) = self.channels.remove(&peer) {
                        self.peers.remove(&c.number);
                    }
                }
            }
        }
        if self.refresh_at.is_some_and(|t| now >= t) {
            self.refresh_at = None;
            self.request(Req::Refresh, now);
        }
        let due: Vec<SocketAddr> = self
            .channels
            .iter()
            .filter(|(_, c)| c.bound && now >= c.renew)
            .map(|(p, _)| *p)
            .collect();
        for peer in due {
            if let Some(c) = self.channels.get_mut(&peer) {
                c.renew = now + PERMISSION_RENEW;
            }
            self.request(Req::Bind(peer), now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers `req` like a TURN server with realm `r`, nonce `n`.
    fn answer(req: &[u8], class: Class, attrs: &[(u16, Vec<u8>)], key: Option<&[u8]>) -> Vec<u8> {
        let m = Message::parse(req).unwrap();
        let mut b = Builder::new(m.method, class, m.tid);
        for (k, v) in attrs {
            b = b.attr(*k, v);
        }
        b.finish(key)
    }

    #[test]
    fn allocates_with_long_term_credentials_then_relays_through_a_channel() {
        let now = Instant::now();
        let mut c = TurnClient::new("u", "p", false, now);
        let first = c.poll().unwrap();
        assert!(
            Message::parse(&first)
                .unwrap()
                .get(stun::USERNAME)
                .is_none()
        );
        c.handle(
            &answer(
                &first,
                Class::Error,
                &[
                    (stun::ERROR_CODE, vec![0, 0, 4, 1]),
                    (stun::REALM, b"r".to_vec()),
                    (stun::NONCE, b"n".to_vec()),
                ],
                None,
            ),
            now,
        );
        let second = c.poll().unwrap();
        let key = stun::long_term_key("u", "r", "p");
        let m = Message::parse(&second).unwrap();
        assert!(m.verify(&key));
        assert_eq!(m.text(stun::USERNAME).as_deref(), Some("u"));
        let relay: SocketAddr = "198.51.100.7:50000".parse().unwrap();
        let ok = Builder::new(stun::ALLOCATE, Class::Success, m.tid)
            .addr(stun::XOR_RELAYED_ADDRESS, relay)
            .u32(stun::LIFETIME, 600)
            .finish(Some(&key));
        c.handle(&ok, now);
        assert_eq!(c.event(), Some(TurnEvent::Allocated(relay)));

        // First packet to a peer: a ChannelBind and a Send indication.
        let peer: SocketAddr = "203.0.113.9:7882".parse().unwrap();
        c.send_to(peer, b"hello", now);
        let bind = c.poll().unwrap();
        let send = Message::parse(c.out.front().unwrap()).unwrap();
        assert_eq!(send.method, stun::SEND);
        assert_eq!(send.addr(stun::XOR_PEER_ADDRESS), Some(peer));
        c.poll();
        let bm = Message::parse(&bind).unwrap();
        assert_eq!(bm.method, stun::CHANNEL_BIND);
        let ok = Builder::new(stun::CHANNEL_BIND, Class::Success, bm.tid).finish(Some(&key));
        c.handle(&ok, now);
        c.send_to(peer, b"again", now);
        assert_eq!(
            c.poll().unwrap(),
            [0x40, 0x00, 0, 5, b'a', b'g', b'a', b'i', b'n']
        );
        // ChannelData back from the peer.
        c.handle(&[0x40, 0x00, 0, 2, 7, 8], now);
        assert_eq!(c.event(), Some(TurnEvent::Data(peer, vec![7, 8])));

        // Refreshed before the lifetime ends.
        c.timeout(now + Duration::from_secs(541));
        let r = c.poll().unwrap();
        let rm = Message::parse(&r).unwrap();
        assert_eq!(rm.method, stun::REFRESH);
        assert!(rm.verify(&key));
        // A refused refresh (credentials expired) ends the allocation.
        let err = Builder::new(stun::REFRESH, Class::Error, rm.tid)
            .attr(stun::ERROR_CODE, &[0, 0, 4, 1])
            .finish(None);
        c.handle(&err, now);
        assert!(matches!(c.event(), Some(TurnEvent::Failed(_))));
        assert!(c.is_done());
    }

    #[test]
    fn udp_requests_are_retransmitted_then_fail() {
        let now = Instant::now();
        let mut c = TurnClient::new("u", "p", false, now);
        let first = c.poll().unwrap();
        let mut t = now;
        for _ in 1..TRIES {
            t = c.next_timeout().unwrap();
            c.timeout(t);
            assert_eq!(c.poll().unwrap(), first);
        }
        c.timeout(c.next_timeout().unwrap().max(t));
        assert!(matches!(c.event(), Some(TurnEvent::Failed(_))));
    }
}
