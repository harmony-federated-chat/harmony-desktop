// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The engine's network: the UDP socket, ICE-TCP connections to the host (RFC 6544, active
//! side, RFC 4571 framing), STUN for server-reflexive candidates, and TURN allocations over UDP,
//! TCP and TLS whose relayed candidates go to the `Rtc`. The `Rtc` says which local candidate
//! a transmit leaves from; [`Net::transmit`] sends it that way.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use harmony_client::chat::IceServer;
use str0m::Candidate;
use str0m::net::{Protocol, TcpType};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;

use crate::backend::MediaError;
use crate::stun::TransId;
use crate::turn::{TurnClient, TurnEvent};

/// How the engine may reach the room's host (harmony-voice §5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IceOptions {
    /// Use UDP at all (a host candidate, STUN, TURN over UDP). Off: only ICE-TCP and TURN over
    /// TCP or TLS.
    pub udp: bool,
    /// ICE-TCP to the host's TCP candidates (RFC 6544, active side).
    pub tcp: bool,
    /// Only relayed candidates (TURN), like WebRTC's `iceTransportPolicy: "relay"`: the host
    /// never learns this device's addresses.
    pub relay_only: bool,
    /// Trust anchors (DER certificates) for `turns:` servers besides the Web PKI roots, for a
    /// TURN server with a private CA.
    pub tls_roots: Vec<Vec<u8>>,
}

impl Default for IceOptions {
    fn default() -> Self {
        Self {
            udp: true,
            tcp: true,
            relay_only: false,
            tls_roots: Vec::new(),
        }
    }
}

/// A simulated bad link for tests: what the engine sends beyond `rate_bps` is dropped.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Impairment {
    /// The link's rate, bit/s.
    pub rate_bps: u64,
}

/// What the sockets and connections hand the driver.
pub(crate) enum NetIn {
    /// A datagram on the UDP socket.
    Udp(SocketAddr, Vec<u8>),
    /// An RFC 4571 frame on the ICE-TCP connection to this host candidate.
    Tcp(SocketAddr, Vec<u8>),
    /// The ICE-TCP connection to this address closed (or never opened).
    TcpClosed(SocketAddr),
    /// A message from a STUN/TURN server over TCP or TLS.
    Server(usize, Vec<u8>),
    /// A server's address, or why there is none (or the connection to it ended).
    Resolved(usize, Result<SocketAddr, String>),
}

/// A packet for the `Rtc`.
pub(crate) struct Packet {
    pub(crate) proto: Protocol,
    pub(crate) source: SocketAddr,
    pub(crate) destination: SocketAddr,
    pub(crate) data: Vec<u8>,
}

/// Counters for [`crate::EngineStats`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NetStats {
    pub(crate) sent_udp: u64,
    pub(crate) sent_tcp: u64,
    pub(crate) sent_relayed: u64,
    pub(crate) relay_allocations: u64,
    pub(crate) relay_losses: u64,
    pub(crate) srflx_candidates: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transport {
    Udp,
    Tcp,
    Tls,
}

/// A `stun:`, `turn:` or `turns:` URL (RFC 7064, RFC 7065).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Url {
    turn: bool,
    host: String,
    port: u16,
    transport: Transport,
}

fn parse_url(url: &str) -> Option<Url> {
    let (scheme, rest) = url.split_once(':')?;
    let (hostport, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (turn, secure) = match scheme.to_ascii_lowercase().as_str() {
        "stun" => (false, false),
        "stuns" => (false, true),
        "turn" => (true, false),
        "turns" => (true, true),
        _ => return None,
    };
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let (h, p) = v6.split_once(']')?;
        (h, p.strip_prefix(':'))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        }
    };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None if secure => 5349,
        None => 3478,
    };
    let tcp = query
        .split('&')
        .any(|kv| kv.eq_ignore_ascii_case("transport=tcp"));
    let transport = match (secure, tcp) {
        (true, _) => Transport::Tls,
        (false, true) => Transport::Tcp,
        (false, false) => Transport::Udp,
    };
    (!host.is_empty()).then(|| Url {
        turn,
        host: host.to_owned(),
        port,
        transport,
    })
}

enum Role {
    /// A binding request for a server-reflexive candidate.
    Stun {
        tid: TransId,
        sent: Option<Instant>,
        tries: u32,
    },
    Turn(Box<TurnClient>),
}

/// A server's URL and TURN credentials.
type FailedServer = (Url, Option<(String, String)>);

struct Server {
    url: Url,
    /// TURN credentials (user, password).
    cred: Option<(String, String)>,
    addr: Option<SocketAddr>,
    role: Role,
    /// The TCP or TLS connection's outgoing messages.
    writer: Option<mpsc::Sender<Vec<u8>>>,
    /// A TURN allocation's relayed candidate, to invalidate when the allocation ends.
    candidate: Option<Candidate>,
}

/// How long the simulated link may queue before it drops.
const SHAPER_QUEUE: Duration = Duration::from_millis(200);

/// The simulated link: a queue released at its rate.
struct Shaper {
    rate_bps: u64,
    busy_until: Instant,
    queue: VecDeque<(Instant, Protocol, SocketAddr, SocketAddr, Vec<u8>)>,
}

/// The sockets, connections and servers of one engine. Owned by the driver task (it spawns
/// the reader tasks), which feeds it [`NetIn`] and the `Rtc`'s transmits.
pub(crate) struct Net {
    /// Sees each datagram sent (tests).
    pub(crate) tap: Option<Arc<dyn Fn(&[u8]) + Send + Sync>>,
    options: IceOptions,
    ip: IpAddr,
    udp: Option<Arc<UdpSocket>>,
    udp_local: Option<SocketAddr>,
    tcp_local: Option<SocketAddr>,
    tcp: HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>,
    servers: HashMap<usize, Server>,
    next_id: usize,
    current: Vec<IceServer>,
    /// Servers that failed (url, credentials), tried again at `retry_at` while `current` still
    /// lists them.
    failed: Vec<FailedServer>,
    retry_at: Option<Instant>,
    retry_delay: Duration,
    /// Relayed candidates of allocations that ended: the engine invalidates them in ICE.
    invalidated: Vec<Candidate>,
    candidates: Vec<Candidate>,
    tx: mpsc::Sender<NetIn>,
    tls: Option<Arc<rustls::ClientConfig>>,
    shaper: Option<Shaper>,
    pub(crate) stats: NetStats,
}

fn failed(e: impl std::fmt::Display) -> MediaError {
    MediaError::Failed(e.to_string())
}

impl Net {
    /// Binds the UDP socket on `ip` (if UDP is allowed) and makes the host candidates (unless
    /// relay-only). Must run inside a tokio runtime.
    pub(crate) fn new(
        options: IceOptions,
        ip: IpAddr,
    ) -> Result<(Self, mpsc::Receiver<NetIn>), MediaError> {
        let (tx, rx) = mpsc::channel(1024);
        let mut candidates = Vec::new();
        let (mut udp, mut udp_local) = (None, None);
        if options.udp {
            let socket = StdUdpSocket::bind(SocketAddr::new(ip, 0)).map_err(failed)?;
            socket.set_nonblocking(true).map_err(failed)?;
            let socket = Arc::new(UdpSocket::from_std(socket).map_err(failed)?);
            let local = socket.local_addr().map_err(failed)?;
            tokio::spawn(read_udp(socket.clone(), tx.clone()));
            if !options.relay_only {
                candidates.push(Candidate::host(local, "udp").map_err(failed)?);
            }
            (udp, udp_local) = (Some(socket), Some(local));
        }
        let mut tcp_local = None;
        if options.tcp && !options.relay_only {
            // An active ICE-TCP candidate: it connects, so its port is the discard port 9.
            let local = SocketAddr::new(ip, 9);
            let c = Candidate::builder()
                .tcp()
                .host(local)
                .tcptype(TcpType::Active)
                .build()
                .map_err(failed)?;
            candidates.push(c);
            tcp_local = Some(local);
        }
        let net = Self {
            tap: None,
            options,
            ip,
            udp,
            udp_local,
            tcp_local,
            tcp: HashMap::new(),
            servers: HashMap::new(),
            next_id: 0,
            current: Vec::new(),
            failed: Vec::new(),
            retry_at: None,
            retry_delay: RETRY_MIN,
            invalidated: Vec::new(),
            candidates,
            tx,
            tls: None,
            shaper: None,
            stats: NetStats::default(),
        };
        Ok((net, rx))
    }

    /// Local candidates found since the last call, for the `Rtc`.
    pub(crate) fn take_candidates(&mut self) -> Vec<Candidate> {
        std::mem::take(&mut self.candidates)
    }

    /// The relayed candidates of allocations that ended since the last call.
    pub(crate) fn take_invalidated(&mut self) -> Vec<Candidate> {
        std::mem::take(&mut self.invalidated)
    }

    /// A server answered: the failure backoff starts over.
    fn server_up(&mut self) {
        self.retry_delay = RETRY_MIN;
    }

    /// The STUN and TURN servers to use. New TURN credentials (core refreshes them before they
    /// expire) make new allocations; the old ones live on until their server refuses a refresh.
    pub(crate) fn set_servers(&mut self, servers: Vec<IceServer>, now: Instant) {
        if servers == self.current {
            return;
        }
        self.current = servers;
        self.failed.clear();
        self.retry_at = None;
        self.retry_delay = RETRY_MIN;
        self.start_servers(None, now);
    }

    /// Starts the servers of `current` (only `only`, if given) that are not running.
    fn start_servers(&mut self, only: Option<&[FailedServer]>, now: Instant) {
        let current = self.current.clone();
        for s in &current {
            for url in s.urls.iter().filter_map(|u| parse_url(u)) {
                let cred = match (&s.username, &s.credential) {
                    (Some(u), Some(p)) if url.turn => Some((u.clone(), p.clone())),
                    _ => None,
                };
                if only.is_some_and(|o| !o.contains(&(url.clone(), cred.clone()))) {
                    continue;
                }
                self.start(url, cred, now);
            }
        }
    }

    fn start(&mut self, url: Url, cred: Option<(String, String)>, now: Instant) {
        let udp = url.transport == Transport::Udp;
        if udp && self.udp.is_none() {
            return;
        }
        if self
            .servers
            .values()
            .any(|v| v.url == url && v.cred == cred)
        {
            return;
        }
        let role = if url.turn {
            let Some((user, pass)) = &cred else {
                return;
            };
            Role::Turn(Box::new(TurnClient::new(user, pass, !udp, now)))
        } else {
            // Server-reflexive candidates are for direct paths, which relay-only
            // forbids; STUN over TCP gives nothing ICE-TCP's active side can use.
            if self.options.relay_only || !udp {
                return;
            }
            Role::Stun {
                tid: crate::stun::trans_id(),
                sent: None,
                tries: 0,
            }
        };
        let id = self.next_id;
        self.next_id += 1;
        let writer = if url.turn {
            let tls = if url.transport == Transport::Tls {
                match self.tls_config() {
                    Ok(c) => Some(c),
                    Err(e) => {
                        tracing::warn!("TLS for TURN: {e}");
                        return;
                    }
                }
            } else {
                None
            };
            let (writer, frames) = mpsc::channel(1024);
            tokio::spawn(connect(id, url.clone(), tls, frames, self.tx.clone()));
            Some(writer)
        } else {
            // STUN goes over the engine's socket: its mapping is the candidate's.
            tokio::spawn(resolve(id, url.clone(), self.tx.clone()));
            None
        };
        self.servers.insert(
            id,
            Server {
                url,
                cred,
                addr: None,
                role,
                writer,
                candidate: None,
            },
        );
        self.flush(id);
    }

    /// Drops a server that failed (an allocation that ended, no answer, no connection); it is
    /// tried again after a growing delay while the credentials in `current` still list it.
    fn server_failed(&mut self, id: usize, now: Instant) {
        let Some(s) = self.servers.remove(&id) else {
            return;
        };
        if let Some(c) = s.candidate {
            tracing::info!("TURN relay {} is gone", c.addr());
            self.stats.relay_losses += 1;
            self.invalidated.push(c);
        }
        let key = (s.url, s.cred);
        if !self.failed.contains(&key) {
            self.failed.push(key);
        }
        if self.retry_at.is_none() {
            self.retry_at = Some(now + self.retry_delay);
        }
    }

    /// Starts the failed servers again once their delay is over.
    fn retry_servers(&mut self, now: Instant) {
        if self.retry_at.is_none_or(|t| now < t) {
            return;
        }
        self.retry_at = None;
        self.retry_delay = (self.retry_delay * 2).min(RETRY_MAX);
        let failed = std::mem::take(&mut self.failed);
        self.start_servers(Some(&failed), now);
    }

    fn tls_config(&mut self) -> Result<Arc<rustls::ClientConfig>, String> {
        if let Some(c) = &self.tls {
            return Ok(c.clone());
        }
        let mut roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        for der in &self.options.tls_roots {
            roots
                .add(rustls::pki_types::CertificateDer::from(der.clone()))
                .map_err(|e| e.to_string())?;
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let config = Arc::new(config);
        self.tls = Some(config.clone());
        Ok(config)
    }

    /// Simulates a bad link (tests); `None` sends what is queued and lifts it.
    pub(crate) fn set_impairment(&mut self, impairment: Option<Impairment>, now: Instant) {
        match impairment {
            Some(i) => {
                let shaper = self.shaper.get_or_insert_with(|| Shaper {
                    rate_bps: i.rate_bps,
                    busy_until: now,
                    queue: VecDeque::new(),
                });
                shaper.rate_bps = i.rate_bps.max(1);
            }
            None => {
                if let Some(s) = self.shaper.take() {
                    for (_, proto, source, destination, data) in s.queue {
                        self.route(proto, source, destination, &data, now);
                    }
                }
            }
        }
    }

    /// Sends a transmit of the `Rtc` the way its local candidate says: through a TURN relay,
    /// over ICE-TCP or the UDP socket.
    pub(crate) fn transmit(
        &mut self,
        proto: Protocol,
        source: SocketAddr,
        destination: SocketAddr,
        data: &[u8],
        now: Instant,
    ) {
        if let Some(tap) = &self.tap {
            tap(data);
        }
        if let Some(s) = &mut self.shaper {
            let start = s.busy_until.max(now);
            if start > now + SHAPER_QUEUE {
                return;
            }
            let bits = u64::try_from(data.len()).unwrap_or(0) * 8;
            s.busy_until = start + Duration::from_micros(bits * 1_000_000 / s.rate_bps);
            s.queue
                .push_back((s.busy_until, proto, source, destination, data.to_vec()));
            return;
        }
        self.route(proto, source, destination, data, now);
    }

    fn route(
        &mut self,
        proto: Protocol,
        source: SocketAddr,
        destination: SocketAddr,
        data: &[u8],
        now: Instant,
    ) {
        let live = |s: &Server| match &s.role {
            Role::Turn(c) => c.relay(),
            Role::Stun { .. } => None,
        };
        let relay = self
            .servers
            .iter()
            .find(|(_, s)| live(s) == Some(source))
            .map(|(id, _)| *id);
        if let Some(id) = relay
            && let Some(Server {
                role: Role::Turn(client),
                ..
            }) = self.servers.get_mut(&id)
        {
            client.send_to(destination, data, now);
            self.stats.sent_relayed += 1;
            self.flush(id);
            return;
        }
        if self.options.relay_only {
            return;
        }
        if proto == Protocol::Tcp {
            if self.tcp_local != Some(source) {
                return;
            }
            let writer = self.tcp.entry(destination).or_insert_with(|| {
                let (writer, frames) = mpsc::channel(1024);
                tokio::spawn(ice_tcp(destination, frames, self.tx.clone()));
                writer
            });
            if writer.try_send(data.to_vec()).is_ok() {
                self.stats.sent_tcp += 1;
            }
        } else if let Some(udp) = &self.udp
            && udp.try_send_to(data, destination).is_ok()
        {
            self.stats.sent_udp += 1;
        }
    }

    /// Handles what came in; gives the packets for the `Rtc`.
    pub(crate) fn input(&mut self, input: NetIn, now: Instant) -> Vec<Packet> {
        let mut packets = Vec::new();
        match input {
            NetIn::Udp(from, data) => {
                let server = self
                    .servers
                    .iter()
                    .find(|(_, s)| s.addr == Some(from) && !s.url.turn);
                if let Some((&id, _)) = server {
                    self.server_message(id, &data, now, &mut packets);
                } else if let Some(local) = self.udp_local {
                    packets.push(Packet {
                        proto: Protocol::Udp,
                        source: from,
                        destination: local,
                        data,
                    });
                }
            }
            NetIn::Tcp(peer, data) => {
                if let Some(local) = self.tcp_local {
                    packets.push(Packet {
                        proto: Protocol::Tcp,
                        source: peer,
                        destination: local,
                        data,
                    });
                }
            }
            NetIn::TcpClosed(peer) => {
                self.tcp.remove(&peer);
            }
            NetIn::Server(id, data) => self.server_message(id, &data, now, &mut packets),
            NetIn::Resolved(id, r) => match r {
                Ok(addr) => {
                    if let Some(s) = self.servers.get_mut(&id) {
                        s.addr = Some(addr);
                    }
                    self.timeout(now);
                }
                Err(e) => {
                    if let Some(s) = self.servers.get(&id) {
                        tracing::warn!("{}:{}: {e}", s.url.host, s.url.port);
                    }
                    self.server_failed(id, now);
                }
            },
        }
        packets
    }

    fn server_message(&mut self, id: usize, data: &[u8], now: Instant, out: &mut Vec<Packet>) {
        let Some(s) = self.servers.get_mut(&id) else {
            return;
        };
        match &mut s.role {
            Role::Stun { tid, .. } => {
                let Some(m) = crate::stun::Message::parse(data) else {
                    return;
                };
                if m.tid != *tid {
                    return;
                }
                let mapped = m.addr(crate::stun::XOR_MAPPED_ADDRESS);
                self.servers.remove(&id);
                if let (Some(mapped), Some(base)) = (mapped, self.udp_local)
                    && let Ok(c) = Candidate::server_reflexive(mapped, base, "udp")
                {
                    self.stats.srflx_candidates += 1;
                    self.candidates.push(c);
                    self.server_up();
                }
            }
            Role::Turn(client) => {
                client.handle(data, now);
                self.flush(id);
                self.turn_events(id, out, now);
            }
        }
    }

    fn turn_events(&mut self, id: usize, out: &mut Vec<Packet>, now: Instant) {
        let Some(Server {
            role: Role::Turn(client),
            candidate,
            ..
        }) = self.servers.get_mut(&id)
        else {
            return;
        };
        let relay = client.relay();
        let mut done = false;
        while let Some(e) = client.event() {
            match e {
                TurnEvent::Allocated(addr) => {
                    self.stats.relay_allocations += 1;
                    // The relay's address towards peers is UDP whatever reaches the server.
                    match Candidate::relayed(addr, SocketAddr::new(self.ip, 0), "udp") {
                        Ok(c) => {
                            *candidate = Some(c.clone());
                            self.candidates.push(c);
                            self.retry_delay = RETRY_MIN;
                        }
                        Err(e) => tracing::warn!("relayed candidate: {e}"),
                    }
                }
                TurnEvent::Data(peer, data) => {
                    if let Some(relay) = relay {
                        out.push(Packet {
                            proto: Protocol::Udp,
                            source: peer,
                            destination: relay,
                            data,
                        });
                    }
                }
                TurnEvent::Failed(why) => {
                    tracing::warn!("TURN allocation: {why}");
                    done = true;
                }
            }
        }
        if done {
            self.server_failed(id, now);
        }
    }

    /// Moves a TURN server's waiting messages to its socket or connection.
    fn flush(&mut self, id: usize) {
        let Some(s) = self.servers.get_mut(&id) else {
            return;
        };
        if let (Role::Turn(client), Some(w)) = (&mut s.role, &s.writer) {
            while let Some(m) = client.poll() {
                let _ = w.try_send(m);
            }
        }
    }

    /// The call ended: gives every TURN allocation back, best effort (the messages are queued
    /// to the sockets; no answer is waited for).
    pub(crate) fn release_relays(&mut self) {
        let ids: Vec<usize> = self.servers.keys().copied().collect();
        for id in ids {
            if let Some(Server {
                role: Role::Turn(client),
                ..
            }) = self.servers.get_mut(&id)
            {
                client.release();
            }
            self.flush(id);
        }
    }

    /// When [`timeout`](Self::timeout) wants to run next.
    pub(crate) fn next_timeout(&self) -> Option<Instant> {
        let servers = self.servers.values().filter_map(|s| match &s.role {
            Role::Stun { sent, tries, .. } => s
                .addr
                .map(|_| sent.map_or_else(Instant::now, |t| t + STUN_RTO * (1 << tries))),
            Role::Turn(c) => c.next_timeout(),
        });
        let shaped = self
            .shaper
            .as_ref()
            .and_then(|s| s.queue.front().map(|q| q.0));
        servers.chain(shaped).chain(self.retry_at).min()
    }

    /// Retransmissions, refreshes, the simulated link's queue.
    pub(crate) fn timeout(&mut self, now: Instant) {
        self.retry_servers(now);
        let ids: Vec<usize> = self.servers.keys().copied().collect();
        let mut out = Vec::new();
        for id in ids {
            let Some(s) = self.servers.get_mut(&id) else {
                continue;
            };
            match &mut s.role {
                Role::Stun { tid, sent, tries } => {
                    let (Some(addr), Some(udp)) = (s.addr, &self.udp) else {
                        continue;
                    };
                    if sent.is_some_and(|t| now < t + STUN_RTO * (1 << *tries)) {
                        continue;
                    }
                    if *tries >= 3 {
                        tracing::debug!("no STUN answer from {addr}");
                        self.server_failed(id, now);
                        continue;
                    }
                    let m = crate::stun::Builder::new(
                        crate::stun::BINDING,
                        crate::stun::Class::Request,
                        *tid,
                    )
                    .finish(None);
                    let _ = udp.try_send_to(&m, addr);
                    if sent.is_some() {
                        *tries += 1;
                    }
                    *sent = Some(now);
                }
                Role::Turn(client) => {
                    client.timeout(now);
                    self.flush(id);
                    self.turn_events(id, &mut out, now);
                }
            }
        }
        while let Some(s) = &mut self.shaper {
            if s.queue.front().is_none_or(|q| q.0 > now) {
                break;
            }
            let (_, proto, source, destination, data) = s.queue.pop_front().expect("front");
            self.route(proto, source, destination, &data, now);
        }
    }
}

/// Failed STUN and TURN servers are tried again after 2 s, then 4 s ... up to a minute.
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(60);

/// STUN binding retransmissions: 500 ms, doubling, 3 tries.
const STUN_RTO: Duration = Duration::from_millis(500);

/// Reads the UDP socket until the driver is gone.
async fn read_udp(socket: Arc<UdpSocket>, tx: mpsc::Sender<NetIn>) {
    let mut buf = vec![0u8; 2048];
    loop {
        let r = tokio::select! {
            r = socket.recv_from(&mut buf) => r,
            () = tx.closed() => return,
        };
        match r {
            Ok((n, from)) => {
                if tx.send(NetIn::Udp(from, buf[..n].to_vec())).await.is_err() {
                    return;
                }
            }
            // ICMP errors (port unreachable) surface here on some platforms.
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

async fn lookup(url: &Url) -> Result<SocketAddr, String> {
    tokio::net::lookup_host((url.host.as_str(), url.port))
        .await
        .map_err(|e| e.to_string())?
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| "no IPv4 address".to_owned())
}

async fn resolve(id: usize, url: Url, tx: mpsc::Sender<NetIn>) {
    let r = lookup(&url).await;
    let _ = tx.send(NetIn::Resolved(id, r)).await;
}

/// A TURN server over UDP (a socket of its own: one allocation per 5-tuple, and new
/// credentials need a new allocation), TCP or TLS (STUN messages and ChannelData padded to 4
/// bytes back to back, RFC 8656 §12.5).
async fn connect(
    id: usize,
    url: Url,
    tls: Option<Arc<rustls::ClientConfig>>,
    frames: mpsc::Receiver<Vec<u8>>,
    tx: mpsc::Sender<NetIn>,
) {
    if url.transport == Transport::Udp {
        let end = match turn_udp(id, &url, frames, &tx).await {
            Ok(never) => match never {},
            Err(e) => e,
        };
        let _ = tx.send(NetIn::Resolved(id, Err(end))).await;
        return;
    }
    let r = async {
        let addr = lookup(&url).await?;
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| "connect timed out".to_owned())?
            .map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true);
        Ok::<_, String>((addr, stream))
    }
    .await;
    let (addr, stream) = match r {
        Ok(v) => v,
        Err(e) => {
            let _ = tx.send(NetIn::Resolved(id, Err(e))).await;
            return;
        }
    };
    let end = if let Some(config) = tls {
        {
            let name = match rustls::pki_types::ServerName::try_from(url.host.clone()) {
                Ok(n) => n,
                Err(e) => {
                    let _ = tx.send(NetIn::Resolved(id, Err(e.to_string()))).await;
                    return;
                }
            };
            let connector = tokio_rustls::TlsConnector::from(config);
            match tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(name, stream)).await {
                Ok(Ok(s)) => {
                    let _ = tx.send(NetIn::Resolved(id, Ok(addr))).await;
                    turn_stream(id, s, frames, &tx).await
                }
                Ok(Err(e)) => format!("TLS: {e}"),
                Err(_) => "TLS handshake timed out".to_owned(),
            }
        }
    } else {
        let _ = tx.send(NetIn::Resolved(id, Ok(addr))).await;
        turn_stream(id, stream, frames, &tx).await
    };
    let _ = tx.send(NetIn::Resolved(id, Err(end))).await;
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

async fn turn_udp(
    id: usize,
    url: &Url,
    mut frames: mpsc::Receiver<Vec<u8>>,
    tx: &mpsc::Sender<NetIn>,
) -> Result<std::convert::Infallible, String> {
    let addr = lookup(url).await?;
    let socket = UdpSocket::bind(SocketAddr::new(IpAddr::from([0, 0, 0, 0]), 0))
        .await
        .map_err(|e| e.to_string())?;
    socket.connect(addr).await.map_err(|e| e.to_string())?;
    let _ = tx.send(NetIn::Resolved(id, Ok(addr))).await;
    udp_loop(id, &socket, &mut frames, tx).await
}

/// Moves messages between the engine and a connected TURN socket. What the engine queued is
/// always sent first and, when the engine is gone, still sent before this ends: the release of
/// an allocation (V1t4b CD6) is queued right before the engine stops listening.
async fn udp_loop(
    id: usize,
    socket: &UdpSocket,
    frames: &mut mpsc::Receiver<Vec<u8>>,
    tx: &mpsc::Sender<NetIn>,
) -> Result<std::convert::Infallible, String> {
    let mut buf = vec![0u8; 2048];
    loop {
        tokio::select! {
            biased;
            f = frames.recv() => {
                let f = f.ok_or("closed")?;
                let _ = socket.send(&f).await;
            }
            r = socket.recv(&mut buf) => {
                // ICMP errors (port unreachable) surface here; the client retransmits.
                if let Ok(n) = r && tx.send(NetIn::Server(id, buf[..n].to_vec())).await.is_err() {
                    while let Ok(f) = frames.try_recv() {
                        let _ = socket.send(&f).await;
                    }
                    return Err("closed".into());
                }
            }
        }
    }
}

/// Moves messages both ways until either side ends; gives the reason.
async fn turn_stream<S: AsyncRead + AsyncWrite + Unpin>(
    id: usize,
    stream: S,
    mut frames: mpsc::Receiver<Vec<u8>>,
    tx: &mpsc::Sender<NetIn>,
) -> String {
    let (mut read, mut write) = tokio::io::split(stream);
    let writer = async {
        while let Some(f) = frames.recv().await {
            if write.write_all(&f).await.is_err() {
                return "write failed".to_owned();
            }
        }
        "closed".to_owned()
    };
    let reader = async {
        loop {
            let mut head = [0u8; 4];
            if read.read_exact(&mut head).await.is_err() {
                return "connection closed".to_owned();
            }
            let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
            // STUN: 20-byte header; ChannelData: 4, padded to 4 over streams.
            let rest = if head[0] & 0xC0 == 0 {
                len + 16
            } else {
                len.div_ceil(4) * 4
            };
            let mut msg = head.to_vec();
            msg.resize(4 + rest, 0);
            if read.read_exact(&mut msg[4..]).await.is_err() {
                return "connection closed".to_owned();
            }
            if tx.send(NetIn::Server(id, msg)).await.is_err() {
                return "closed".to_owned();
            }
        }
    };
    tokio::select! {
        // The writer first: what the engine queued (a release) goes out before the end.
        biased;
        r = writer => r,
        r = reader => r,
        () = tx.closed() => "closed".to_owned(),
    }
}

/// An ICE-TCP connection to a host's passive candidate: RFC 4571 frames both ways.
async fn ice_tcp(peer: SocketAddr, mut frames: mpsc::Receiver<Vec<u8>>, tx: mpsc::Sender<NetIn>) {
    if let Ok(Ok(stream)) = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(peer)).await {
        let _ = stream.set_nodelay(true);
        let (mut read, mut write) = stream.into_split();
        let writer = async {
            while let Some(f) = frames.recv().await {
                let Ok(len) = u16::try_from(f.len()) else {
                    continue;
                };
                let mut out = Vec::with_capacity(f.len() + 2);
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(&f);
                if write.write_all(&out).await.is_err() {
                    return;
                }
            }
        };
        let reader = async {
            loop {
                let Ok(len) = read.read_u16().await else {
                    return;
                };
                let mut data = vec![0u8; usize::from(len)];
                if read.read_exact(&mut data).await.is_err() {
                    return;
                }
                if tx.send(NetIn::Tcp(peer, data)).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            () = writer => {}
            () = reader => {}
            () = tx.closed() => {}
        }
    }
    let _ = tx.send(NetIn::TcpClosed(peer)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ice_server_urls_parse() {
        let u = parse_url("turns:turn.example.org?transport=tcp").unwrap();
        assert_eq!(
            (u.turn, u.host.as_str(), u.port, u.transport),
            (true, "turn.example.org", 5349, Transport::Tls)
        );
        let u = parse_url("turn:[2001:db8::1]:3479?transport=tcp").unwrap();
        assert_eq!(
            (u.host.as_str(), u.port, u.transport),
            ("2001:db8::1", 3479, Transport::Tcp)
        );
        let u = parse_url("stun:127.0.0.1").unwrap();
        assert_eq!((u.turn, u.port, u.transport), (false, 3478, Transport::Udp));
        assert!(parse_url("http://x").is_none());
    }

    fn net() -> Net {
        Net::new(IceOptions::default(), "127.0.0.1".parse().unwrap())
            .unwrap()
            .0
    }

    fn turn_creds(user: &str) -> Vec<IceServer> {
        vec![IceServer {
            urls: vec!["turn:127.0.0.1:9?transport=udp".into()],
            username: Some(user.into()),
            credential: Some("p".into()),
        }]
    }

    /// A rotation: the first allocation is refused, its candidate is invalidated in ICE (so the
    /// pairs stay symmetric) and nothing is sent from its address any more, neither through the
    /// new allocation nor from the host socket.
    #[tokio::test]
    async fn a_failed_allocation_invalidates_its_candidate() {
        let now = Instant::now();
        let mut n = net();
        let (old, new): (SocketAddr, SocketAddr) = (
            "198.51.100.1:5000".parse().unwrap(),
            "198.51.100.1:5001".parse().unwrap(),
        );
        let url = parse_url("turn:127.0.0.1:9?transport=udp").unwrap();
        for (id, relay) in [(0, old), (1, new)] {
            n.servers.insert(
                id,
                Server {
                    url: url.clone(),
                    cred: Some((format!("u{id}"), "p".into())),
                    addr: None,
                    role: Role::Turn(Box::new(TurnClient::allocated(relay, now))),
                    writer: None,
                    candidate: Candidate::relayed(relay, "10.0.0.1:0".parse().unwrap(), "udp").ok(),
                },
            );
        }
        assert_eq!(n.take_invalidated().len(), 0);
        n.server_failed(0, now);
        let gone = n.take_invalidated();
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].addr(), old);
        assert_eq!(n.take_invalidated().len(), 0);
        let peer: SocketAddr = "203.0.113.9:7882".parse().unwrap();
        n.route(Protocol::Udp, old, peer, b"media", now);
        assert_eq!((n.stats.sent_relayed, n.stats.sent_udp), (0, 0));
        // The live one still carries its own.
        n.route(Protocol::Udp, new, peer, b"media", now);
        assert_eq!(n.stats.sent_relayed, 1);
    }

    /// The retry delay grows while a server keeps failing and starts over once one works.
    #[tokio::test]
    async fn the_retry_delay_resets_when_a_server_works_again() {
        let now = Instant::now();
        let mut n = net();
        let relay: SocketAddr = "198.51.100.1:5000".parse().unwrap();
        let mut client = TurnClient::allocated(relay, now);
        client.push_event(TurnEvent::Allocated(relay));
        n.servers.insert(
            0,
            Server {
                url: parse_url("turn:127.0.0.1:9?transport=udp").unwrap(),
                cred: Some(("u".into(), "p".into())),
                addr: None,
                role: Role::Turn(Box::new(client)),
                writer: None,
                candidate: None,
            },
        );
        n.retry_delay = Duration::from_secs(32);
        n.turn_events(0, &mut Vec::new(), now);
        assert_eq!(n.retry_delay, RETRY_MIN, "an allocation resets it");
        assert!(n.servers[&0].candidate.is_some());
        n.retry_delay = Duration::from_secs(32);
        n.server_up();
        assert_eq!(n.retry_delay, RETRY_MIN, "so does a STUN binding");
    }

    /// A failed server (no connection, a refused allocation) is started again after a delay,
    /// with the same credentials, and not at all once they are gone.
    #[tokio::test]
    async fn failed_servers_are_retried_while_their_credentials_stand() {
        let now = Instant::now();
        let mut n = net();
        n.set_servers(turn_creds("a"), now);
        assert_eq!(n.servers.len(), 1);
        let id = *n.servers.keys().next().unwrap();
        n.input(NetIn::Resolved(id, Err("reset".into())), now);
        assert!(n.servers.is_empty());
        n.timeout(now + Duration::from_secs(1));
        assert!(n.servers.is_empty(), "not before the delay");
        assert_eq!(n.next_timeout(), Some(now + RETRY_MIN));
        n.timeout(now + RETRY_MIN);
        assert_eq!(n.servers.len(), 1, "started again");
        // The same list again does not duplicate a running one.
        n.set_servers(turn_creds("a"), now);
        assert_eq!(n.servers.len(), 1);
        // It fails again, then new credentials replace the list: no retry of the old ones.
        let id = *n.servers.keys().next().unwrap();
        n.input(NetIn::Resolved(id, Err("reset".into())), now);
        n.set_servers(turn_creds("b"), now);
        assert_eq!(n.servers.len(), 1);
        assert!(n.retry_at.is_none());
    }

    /// A TURN server on loopback that allocates (long-term credentials, user `u`, password `p`)
    /// and records the lifetime of every Refresh without ever answering it.
    fn fake_turn(
        noisy: bool,
    ) -> (
        SocketAddr,
        Arc<std::sync::Mutex<Vec<u32>>>,
        Arc<std::sync::atomic::AtomicBool>,
    ) {
        use crate::stun::{self, Builder, Class, Message};
        let socket = StdUdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(if noisy { 1 } else { 50 })))
            .unwrap();
        let addr = socket.local_addr().unwrap();
        let refreshes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (seen, halt) = (refreshes.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let mut client = None;
            while !halt.load(std::sync::atomic::Ordering::SeqCst) {
                // A relayed call: packets arrive all the time (ChannelData of a channel nobody bound: ignored).
                if let (true, Some(to)) = (noisy, client) {
                    let _ = socket.send_to(&[0x40, 0x00, 0x00, 0x04, 1, 2, 3, 4], to);
                }
                let Ok((n, from)) = socket.recv_from(&mut buf) else {
                    continue;
                };
                let Some(m) = Message::parse(&buf[..n]) else {
                    continue;
                };
                if m.method == stun::REFRESH {
                    seen.lock()
                        .unwrap()
                        .push(m.u32(stun::LIFETIME).unwrap_or(u32::MAX));
                } else if m.method == stun::ALLOCATE && m.get(stun::USERNAME).is_none() {
                    let reply = Builder::new(stun::ALLOCATE, Class::Error, m.tid)
                        .attr(stun::ERROR_CODE, &[0, 0, 4, 1])
                        .attr(stun::REALM, b"r")
                        .attr(stun::NONCE, b"n")
                        .finish(None);
                    let _ = socket.send_to(&reply, from);
                } else if m.method == stun::ALLOCATE {
                    let key = stun::long_term_key("u", "r", "p");
                    let reply = Builder::new(stun::ALLOCATE, Class::Success, m.tid)
                        .addr(
                            stun::XOR_RELAYED_ADDRESS,
                            "127.0.0.1:40000".parse().unwrap(),
                        )
                        .u32(stun::LIFETIME, 600)
                        .finish(Some(&key));
                    client = Some(from);
                    let _ = socket.send_to(&reply, from);
                }
            }
        });
        (addr, refreshes, stop)
    }

    /// The socket loop sends what was queued, also when the engine has stopped listening and
    /// packets keep arriving (the select picks between ready branches at random).
    #[tokio::test]
    async fn the_socket_loop_sends_the_queued_release_when_the_engine_is_gone() {
        for n in 0..40 {
            let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            client.connect(server.local_addr().unwrap()).await.unwrap();
            server.connect(client.local_addr().unwrap()).await.unwrap();
            server.send(&[0xff; 32]).await.unwrap();
            // Let the reactor see the packet, so both branches are ready.
            client.readable().await.unwrap();
            let (ftx, mut frames) = mpsc::channel(8);
            ftx.send(b"refresh".to_vec()).await.unwrap();
            let (tx, rx) = mpsc::channel(1);
            drop(rx);
            let end = udp_loop(1, &client, &mut frames, &tx).await;
            assert!(end.is_err());
            let mut buf = [0u8; 64];
            let got = tokio::time::timeout(Duration::from_secs(1), server.recv(&mut buf))
                .await
                .unwrap_or_else(|_| panic!("round {n}: the release was lost"))
                .unwrap();
            assert_eq!(&buf[..got], b"refresh");
        }
    }

    /// An engine with a TURN allocation on `addr`, waited for.
    async fn engine_with_allocation(addr: SocketAddr) -> crate::engine::MediaEngine {
        use crate::engine::{EngineConfig, MediaEngine};
        use crate::fake::{FakeAudio, FakeVideo};
        use harmony_client::chat::PeerMedia;
        let video = Arc::new(FakeVideo::new(320, 180, 30));
        let mut config = EngineConfig::new(
            Arc::new(FakeAudio::tone(440.0)),
            video.clone(),
            video,
            crate::codec::native().unwrap(),
        );
        config.bind = "127.0.0.1".parse().unwrap();
        let (engine, _events) = MediaEngine::start(config, "c1", Arc::new(Vec::new)).unwrap();
        engine.set_ice_servers(vec![IceServer {
            urls: vec![format!("turn:127.0.0.1:{}?transport=udp", addr.port())],
            username: Some("u".into()),
            credential: Some("p".into()),
        }]);
        let end = Instant::now() + Duration::from_secs(10);
        while engine.stats().relay_allocations == 0 {
            assert!(Instant::now() < end, "no allocation");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        engine
    }

    async fn the_refresh_arrives(refreshes: &std::sync::Mutex<Vec<u32>>) {
        let end = Instant::now() + Duration::from_secs(10);
        while refreshes.lock().unwrap().is_empty() {
            assert!(Instant::now() < end, "no Refresh was sent on close");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// M12: ending the call gives the allocation back (Refresh with lifetime 0, RFC 8656), and
    /// never waits for the server's answer (this one never answers).
    #[tokio::test(flavor = "multi_thread")]
    async fn closing_the_engine_releases_the_turn_allocation_without_waiting() {
        use harmony_client::chat::PeerMedia;
        let (addr, refreshes, stop) = fake_turn(false);
        let engine = engine_with_allocation(addr).await;
        assert!(refreshes.lock().unwrap().is_empty());
        let started = Instant::now();
        PeerMedia::close(&engine);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "close waited"
        );
        the_refresh_arrives(&refreshes).await;
        assert_eq!(*refreshes.lock().unwrap(), vec![0]);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// V1t4b (CD6): the desktop drops the engine right after `close()`, and on a relayed call
    /// packets keep coming: the Refresh must still go out.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_release_goes_out_when_the_engine_is_dropped_at_once_and_packets_keep_coming() {
        use harmony_client::chat::PeerMedia;
        for _ in 0..5 {
            let (addr, refreshes, stop) = fake_turn(true);
            let engine = engine_with_allocation(addr).await;
            // Let the relay traffic run for a moment, as in a call.
            tokio::time::sleep(Duration::from_millis(100)).await;
            PeerMedia::close(&engine);
            drop(engine);
            the_refresh_arrives(&refreshes).await;
            assert_eq!(*refreshes.lock().unwrap(), vec![0]);
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}
