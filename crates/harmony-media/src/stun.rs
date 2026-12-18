// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! STUN messages (RFC 8489), as far as a binding request and the TURN client (RFC 8656) need
//! them: XOR addresses, long-term credentials (MESSAGE-INTEGRITY), FINGERPRINT.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use hmac::{Hmac, Mac};
use md5::Digest;

const MAGIC: u32 = 0x2112_A442;
const HEADER: usize = 20;

pub(crate) const BINDING: u16 = 0x001;
pub(crate) const ALLOCATE: u16 = 0x003;
pub(crate) const REFRESH: u16 = 0x004;
pub(crate) const SEND: u16 = 0x006;
pub(crate) const DATA: u16 = 0x007;
pub(crate) const CHANNEL_BIND: u16 = 0x009;
pub(crate) const CREATE_PERMISSION: u16 = 0x008;

pub(crate) const USERNAME: u16 = 0x0006;
const MESSAGE_INTEGRITY: u16 = 0x0008;
pub(crate) const ERROR_CODE: u16 = 0x0009;
pub(crate) const CHANNEL_NUMBER: u16 = 0x000C;
pub(crate) const LIFETIME: u16 = 0x000D;
pub(crate) const XOR_PEER_ADDRESS: u16 = 0x0012;
pub(crate) const DATA_ATTR: u16 = 0x0013;
pub(crate) const REALM: u16 = 0x0014;
pub(crate) const NONCE: u16 = 0x0015;
pub(crate) const XOR_RELAYED_ADDRESS: u16 = 0x0016;
pub(crate) const REQUESTED_TRANSPORT: u16 = 0x0019;
pub(crate) const XOR_MAPPED_ADDRESS: u16 = 0x0020;
const FINGERPRINT: u16 = 0x8028;

/// A transaction id.
pub(crate) type TransId = [u8; 12];

/// A fresh random transaction id.
pub(crate) fn trans_id() -> TransId {
    rand::random()
}

/// The message class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Request,
    Indication,
    Success,
    Error,
}

impl Class {
    fn bits(self) -> u16 {
        match self {
            Self::Request => 0x000,
            Self::Indication => 0x010,
            Self::Success => 0x100,
            Self::Error => 0x110,
        }
    }
}

/// The long-term credential key: MD5(username ":" realm ":" password).
pub(crate) fn long_term_key(username: &str, realm: &str, password: &str) -> [u8; 16] {
    md5::Md5::digest(format!("{username}:{realm}:{password}")).into()
}

/// Whether `b` looks like a STUN message (RFC 7983 demultiplexing plus the magic cookie).
pub(crate) fn is_stun(b: &[u8]) -> bool {
    b.len() >= HEADER && b[0] < 2 && b[4..8] == MAGIC.to_be_bytes()
}

/// A message being built (methods below 0x10 only, which is all this client uses).
pub(crate) struct Builder {
    buf: Vec<u8>,
}

impl Builder {
    pub(crate) fn new(method: u16, class: Class, tid: TransId) -> Self {
        let mut buf = Vec::with_capacity(128);
        buf.extend_from_slice(&(method | class.bits()).to_be_bytes());
        buf.extend_from_slice(&[0, 0]);
        buf.extend_from_slice(&MAGIC.to_be_bytes());
        buf.extend_from_slice(&tid);
        Self { buf }
    }

    pub(crate) fn attr(mut self, kind: u16, value: &[u8]) -> Self {
        self.buf.extend_from_slice(&kind.to_be_bytes());
        self.buf
            .extend_from_slice(&u16::try_from(value.len()).unwrap_or(0).to_be_bytes());
        self.buf.extend_from_slice(value);
        while !self.buf.len().is_multiple_of(4) {
            self.buf.push(0);
        }
        self.set_len(0);
        self
    }

    pub(crate) fn u32(self, kind: u16, value: u32) -> Self {
        self.attr(kind, &value.to_be_bytes())
    }

    pub(crate) fn addr(self, kind: u16, addr: SocketAddr) -> Self {
        let tid: TransId = self.buf[8..20].try_into().expect("header");
        let v = xor_addr(addr, &tid);
        self.attr(kind, &v)
    }

    /// The message length field, with `extra` bytes of attributes still to come.
    fn set_len(&mut self, extra: usize) {
        let len = u16::try_from(self.buf.len() - HEADER + extra).unwrap_or(u16::MAX);
        self.buf[2..4].copy_from_slice(&len.to_be_bytes());
    }

    /// Adds MESSAGE-INTEGRITY (with `key`) and FINGERPRINT.
    pub(crate) fn finish(mut self, key: Option<&[u8]>) -> Vec<u8> {
        if let Some(key) = key {
            self.set_len(24);
            let mac = hmac_sha1(key, &self.buf);
            self = self.attr(MESSAGE_INTEGRITY, &mac);
        }
        self.set_len(8);
        let crc = crc32fast::hash(&self.buf) ^ 0x5354_554e;
        self.attr(FINGERPRINT, &crc.to_be_bytes()).buf
    }
}

fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(key).expect("any key length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn xor_addr(addr: SocketAddr, tid: &TransId) -> Vec<u8> {
    let port = addr.port() ^ (MAGIC >> 16) as u16;
    let mut v = vec![0];
    match addr.ip() {
        IpAddr::V4(ip) => {
            v.push(1);
            v.extend_from_slice(&port.to_be_bytes());
            v.extend_from_slice(&(u32::from(ip) ^ MAGIC).to_be_bytes());
        }
        IpAddr::V6(ip) => {
            v.push(2);
            v.extend_from_slice(&port.to_be_bytes());
            let mut mask = MAGIC.to_be_bytes().to_vec();
            mask.extend_from_slice(tid);
            v.extend(ip.octets().iter().zip(mask).map(|(a, m)| a ^ m));
        }
    }
    v
}

/// A parsed message.
pub(crate) struct Message<'a> {
    pub(crate) method: u16,
    pub(crate) class: Class,
    pub(crate) tid: TransId,
    raw: &'a [u8],
    /// Kind, value and the attribute's offset in `raw`.
    attrs: Vec<(u16, &'a [u8], usize)>,
}

impl<'a> Message<'a> {
    pub(crate) fn parse(raw: &'a [u8]) -> Option<Self> {
        if !is_stun(raw) {
            return None;
        }
        let kind = u16::from_be_bytes([raw[0], raw[1]]);
        let len = usize::from(u16::from_be_bytes([raw[2], raw[3]]));
        let raw = raw.get(..HEADER + len)?;
        let class = match kind & 0x110 {
            0x000 => Class::Request,
            0x010 => Class::Indication,
            0x100 => Class::Success,
            _ => Class::Error,
        };
        let method = (kind & 0x000F) | ((kind & 0x00E0) >> 1) | ((kind & 0x3E00) >> 2);
        let mut attrs = Vec::new();
        let mut at = HEADER;
        while at + 4 <= raw.len() {
            let t = u16::from_be_bytes([raw[at], raw[at + 1]]);
            let l = usize::from(u16::from_be_bytes([raw[at + 2], raw[at + 3]]));
            let v = raw.get(at + 4..at + 4 + l)?;
            attrs.push((t, v, at));
            at += 4 + l.div_ceil(4) * 4;
        }
        Some(Self {
            method,
            class,
            tid: raw[8..20].try_into().ok()?,
            raw,
            attrs,
        })
    }

    pub(crate) fn get(&self, kind: u16) -> Option<&'a [u8]> {
        self.attrs.iter().find(|a| a.0 == kind).map(|a| a.1)
    }

    pub(crate) fn text(&self, kind: u16) -> Option<String> {
        self.get(kind)
            .map(|v| String::from_utf8_lossy(v).into_owned())
    }

    pub(crate) fn u32(&self, kind: u16) -> Option<u32> {
        Some(u32::from_be_bytes(
            self.get(kind)?.get(..4)?.try_into().ok()?,
        ))
    }

    pub(crate) fn addr(&self, kind: u16) -> Option<SocketAddr> {
        let v = self.get(kind)?;
        let port = u16::from_be_bytes([*v.get(2)?, *v.get(3)?]) ^ (MAGIC >> 16) as u16;
        let ip = match v.get(1)? {
            1 => {
                let x = u32::from_be_bytes(v.get(4..8)?.try_into().ok()?);
                IpAddr::V4(Ipv4Addr::from(x ^ MAGIC))
            }
            2 => {
                let mut mask = MAGIC.to_be_bytes().to_vec();
                mask.extend_from_slice(&self.tid);
                let mut o = [0u8; 16];
                for (i, b) in v.get(4..20)?.iter().enumerate() {
                    o[i] = b ^ mask[i];
                }
                IpAddr::V6(Ipv6Addr::from(o))
            }
            _ => return None,
        };
        Some(SocketAddr::new(ip, port))
    }

    /// The ERROR-CODE's number (e.g. 401).
    pub(crate) fn error_code(&self) -> Option<u16> {
        let v = self.get(ERROR_CODE)?;
        Some(u16::from(*v.get(2)? & 0x7) * 100 + u16::from(*v.get(3)?))
    }

    /// Whether the MESSAGE-INTEGRITY is there and right for `key`.
    pub(crate) fn verify(&self, key: &[u8]) -> bool {
        let Some(&(_, mac, at)) = self.attrs.iter().find(|a| a.0 == MESSAGE_INTEGRITY) else {
            return false;
        };
        let mut head = self.raw[..at].to_vec();
        let len = u16::try_from(at + 24 - HEADER).unwrap_or(0);
        head[2..4].copy_from_slice(&len.to_be_bytes());
        hmac_sha1(key, &head)[..] == *mac
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_with_integrity_and_xor_addresses() {
        let tid = trans_id();
        let key = long_term_key("user", "realm", "pass");
        let peer: SocketAddr = "203.0.113.5:4000".parse().unwrap();
        let v6: SocketAddr = "[2001:db8::1]:5000".parse().unwrap();
        let raw = Builder::new(ALLOCATE, Class::Success, tid)
            .addr(XOR_RELAYED_ADDRESS, peer)
            .addr(XOR_MAPPED_ADDRESS, v6)
            .u32(LIFETIME, 600)
            .attr(REALM, b"realm")
            .finish(Some(&key));
        let m = Message::parse(&raw).unwrap();
        assert_eq!((m.method, m.class, m.tid), (ALLOCATE, Class::Success, tid));
        assert_eq!(m.addr(XOR_RELAYED_ADDRESS), Some(peer));
        assert_eq!(m.addr(XOR_MAPPED_ADDRESS), Some(v6));
        assert_eq!(m.u32(LIFETIME), Some(600));
        assert_eq!(m.text(REALM).as_deref(), Some("realm"));
        assert!(m.verify(&key));
        assert!(!m.verify(&long_term_key("user", "realm", "other")));
    }

    #[test]
    fn error_codes_and_methods_above_the_class_bits_parse() {
        let raw = Builder::new(CHANNEL_BIND, Class::Error, trans_id())
            .attr(ERROR_CODE, &[0, 0, 4, 38])
            .finish(None);
        let m = Message::parse(&raw).unwrap();
        assert_eq!((m.method, m.class), (CHANNEL_BIND, Class::Error));
        assert_eq!(m.error_code(), Some(438));
        assert!(Message::parse(&[0x40, 0, 0, 4, 1, 2, 3, 4]).is_none());
    }
}
