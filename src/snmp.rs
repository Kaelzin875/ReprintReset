// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cliente SNMP v1 mínimo (só GET), sem dependências externas.

use crate::epson::CtrlChannel;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const OID_SYS_DESCR: &str = "1.3.6.1.2.1.1.1.0";
pub const OID_HR_DEVICE_DESCR: &str = "1.3.6.1.2.1.25.3.2.1.3.1";
pub const OID_IEEE1284_ID: &str = "1.3.6.1.4.1.2699.1.2.1.2.1.1.3.1";
pub const OID_EPSON_CTRL: &str = "1.3.6.1.4.1.1248.1.2.2.44.1.1.2.1";
/// Printer-MIB prtGeneralSerialNumber (coluna; instância costuma ser .1).
pub const OID_PRT_GENERAL_SERIAL: &str = "1.3.6.1.2.1.43.5.1.1.17";

static REQ_ID: AtomicI32 = AtomicI32::new(0);

fn next_req_id() -> i32 {
    if REQ_ID.load(Ordering::Relaxed) == 0 {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() & 0x3FFF_FFFF) as i32)
            .unwrap_or(1)
            .max(1);
        let _ = REQ_ID.compare_exchange(0, seed, Ordering::Relaxed, Ordering::Relaxed);
    }
    REQ_ID.fetch_add(1, Ordering::Relaxed) & 0x7FFF_FFFF
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub request_id: i32,
    pub error_status: i32,
    pub value_tag: u8,
    pub value: Vec<u8>,
    pub oid: Option<String>,
    pub from: Option<IpAddr>,
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut b = vec![tag];
    let n = content.len();
    if n < 0x80 {
        b.push(n as u8);
    } else if n < 0x100 {
        b.push(0x81);
        b.push(n as u8);
    } else {
        b.push(0x82);
        b.push((n >> 8) as u8);
        b.push(n as u8);
    }
    b.extend_from_slice(content);
    b
}

fn ber_int(v: i32) -> Vec<u8> {
    let mut b = v.to_be_bytes().to_vec();
    while b.len() > 1 && ((b[0] == 0 && b[1] & 0x80 == 0) || (b[0] == 0xFF && b[1] & 0x80 != 0)) {
        b.remove(0);
    }
    tlv(0x02, &b)
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    let content: Vec<u8> = parts.iter().flat_map(|p| p.iter().copied()).collect();
    tlv(0x30, &content)
}

pub fn encode_oid(oid: &str) -> Option<Vec<u8>> {
    let arcs: Vec<u32> = oid
        .trim_matches('.')
        .split('.')
        .map(|a| a.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if arcs.len() < 2 || arcs[0] > 2 || (arcs[0] < 2 && arcs[1] > 39) {
        return None;
    }
    let mut b = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for &arc in &arcs[2..] {
        let mut v = arc;
        let mut tmp = vec![(v & 0x7F) as u8];
        v >>= 7;
        while v > 0 {
            tmp.push(0x80 | (v & 0x7F) as u8);
            v >>= 7;
        }
        tmp.reverse();
        b.extend(tmp);
    }
    Some(tlv(0x06, &b))
}

pub fn build_get(oid: &str, community: &str) -> Option<(Vec<u8>, i32)> {
    build_request(0xA0, oid, community)
}

/// GETNEXT (0xA1), para ler a primeira instância de uma coluna de tabela.
pub fn build_get_next(oid: &str, community: &str) -> Option<(Vec<u8>, i32)> {
    build_request(0xA1, oid, community)
}

fn build_request(pdu_tag: u8, oid: &str, community: &str) -> Option<(Vec<u8>, i32)> {
    let req_id = next_req_id();
    let varbind = seq(&[&encode_oid(oid)?, &[0x05, 0x00]]);
    let pdu_content: Vec<u8> = [ber_int(req_id), ber_int(0), ber_int(0), seq(&[&varbind])].concat();
    let pdu = tlv(pdu_tag, &pdu_content);
    Some((
        seq(&[&ber_int(0), &tlv(0x04, community.as_bytes()), &pdu]),
        req_id,
    ))
}

struct Tlv {
    tag: u8,
    start: usize,
    len: usize,
}

/// Lê um TLV com conferência de limites: entrada truncada devolve None (a versão C#
/// podia lançar exceção fora do catch aqui; corrigido no port).
fn read_tlv(b: &[u8], pos: &mut usize) -> Option<Tlv> {
    let tag = *b.get(*pos)?;
    *pos += 1;
    let first_len = *b.get(*pos)?;
    *pos += 1;
    let len = if first_len & 0x80 == 0 {
        first_len as usize
    } else {
        let nb = (first_len & 0x7F) as usize;
        if nb == 0 || nb > 4 {
            return None;
        }
        let mut len = 0usize;
        for _ in 0..nb {
            len = (len << 8) | *b.get(*pos)? as usize;
            *pos += 1;
        }
        len
    };
    let start = *pos;
    if start.checked_add(len)? > b.len() {
        return None;
    }
    *pos += len;
    Some(Tlv { tag, start, len })
}

fn read_int(b: &[u8], start: usize, len: usize) -> Option<i32> {
    if len == 0 || len > 4 || start + len > b.len() {
        return None;
    }
    let mut v: i32 = if b[start] & 0x80 != 0 { -1 } else { 0 };
    for i in 0..len {
        v = (v << 8) | b[start + i] as i32;
    }
    Some(v)
}

pub fn decode_oid(content: &[u8]) -> Option<String> {
    let first = *content.first()?;
    let mut arcs = vec![(first / 40) as u32, (first % 40) as u32];
    let mut value: u32 = 0;
    let mut in_arc = false;
    for &byte in &content[1..] {
        value = value.checked_shl(7)?.checked_add((byte & 0x7F) as u32)?;
        in_arc = true;
        if byte & 0x80 == 0 {
            arcs.push(value);
            value = 0;
            in_arc = false;
        }
    }
    if in_arc {
        return None;
    }
    Some(
        arcs.iter()
            .map(|a| a.to_string())
            .collect::<Vec<_>>()
            .join("."),
    )
}

pub fn parse(b: &[u8]) -> Option<Reply> {
    let mut pos = 0usize;
    let msg = read_tlv(b, &mut pos)?;
    pos = msg.start;
    read_tlv(b, &mut pos)?; // versão
    read_tlv(b, &mut pos)?; // community
    let pdu = read_tlv(b, &mut pos)?;
    if pdu.tag != 0xA2 {
        return None;
    }
    pos = pdu.start;
    let rid = read_tlv(b, &mut pos)?;
    let est = read_tlv(b, &mut pos)?;
    read_tlv(b, &mut pos)?; // error-index
    let vbl = read_tlv(b, &mut pos)?;
    pos = vbl.start;
    let vb = read_tlv(b, &mut pos)?;
    pos = vb.start;
    let oid_tlv = read_tlv(b, &mut pos)?;
    let oid = if oid_tlv.tag == 0x06 {
        decode_oid(&b[oid_tlv.start..oid_tlv.start + oid_tlv.len])
    } else {
        None
    };
    let val = read_tlv(b, &mut pos)?;
    Some(Reply {
        request_id: read_int(b, rid.start, rid.len)?,
        error_status: read_int(b, est.start, est.len)?,
        value_tag: val.tag,
        value: b[val.start..val.start + val.len].to_vec(),
        oid,
        from: None,
    })
}

/// GET unicast. None em timeout ou erro SNMP.
pub fn get(
    ip: Ipv4Addr,
    oid: &str,
    community: &str,
    timeout: Duration,
    retries: u32,
) -> Option<Reply> {
    request(ip, oid, community, timeout, retries, false)
}

/// GETNEXT unicast (primeira instância depois do OID). None em timeout/erro.
pub fn get_next(
    ip: Ipv4Addr,
    oid: &str,
    community: &str,
    timeout: Duration,
    retries: u32,
) -> Option<Reply> {
    request(ip, oid, community, timeout, retries, true)
}

fn request(
    ip: Ipv4Addr,
    oid: &str,
    community: &str,
    timeout: Duration,
    retries: u32,
    next: bool,
) -> Option<Reply> {
    let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    udp.set_read_timeout(Some(timeout)).ok()?;
    for _ in 0..=retries {
        let (pkt, rid) = if next {
            build_get_next(oid, community)?
        } else {
            build_get(oid, community)?
        };
        udp.send_to(&pkt, (ip, 161)).ok()?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let mut buf = [0u8; 8192];
            match udp.recv_from(&mut buf) {
                Ok((n, from)) => {
                    let Some(mut r) = parse(&buf[..n]) else {
                        continue;
                    };
                    if r.request_id != rid {
                        continue;
                    }
                    r.from = Some(from.ip());
                    if r.error_status != 0 || matches!(r.value_tag, 0x80..=0x82) {
                        return None;
                    }
                    return Some(r);
                }
                Err(_) => break,
            }
        }
    }
    None
}

/// Número de série pela Printer-MIB (prtGeneralSerialNumber), via GETNEXT
/// na coluna para não presumir o índice da instância. Só exibição.
pub fn printer_serial(ip: Ipv4Addr, community: &str, timeout: Duration) -> Option<String> {
    let reply = get_next(ip, OID_PRT_GENERAL_SERIAL, community, timeout, 0)?;
    let oid = reply.oid.as_deref()?;
    if !oid.starts_with(&format!("{OID_PRT_GENERAL_SERIAL}.")) {
        return None;
    }
    crate::discovery::sanitize_serial(&String::from_utf8_lossy(&reply.value))
}

/// Procura impressoras por broadcast SNMP: global (255.255.255.255) e o
/// broadcast dirigido de cada sub-rede local, como a versão C#.
pub fn discover(wait: Duration, community: &str) -> Vec<(Ipv4Addr, String)> {
    discover_to(&crate::discovery::broadcast_targets(), wait, community)
}

pub fn discover_to(
    targets: &[Ipv4Addr],
    wait: Duration,
    community: &str,
) -> Vec<(Ipv4Addr, String)> {
    let mut found: Vec<(Ipv4Addr, String)> = Vec::new();
    let Ok(udp) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
        return found;
    };
    let _ = udp.set_broadcast(true);
    let _ = udp.set_read_timeout(Some(Duration::from_millis(300)));
    let Some((pkt, rid)) = build_get(OID_SYS_DESCR, community) else {
        return found;
    };
    for _ in 0..2 {
        for target in targets {
            let _ = udp.send_to(&pkt, (*target, 161));
        }
    }
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        let mut buf = [0u8; 8192];
        if let Ok((n, from)) = udp.recv_from(&mut buf) {
            if let Some(r) = parse(&buf[..n]) {
                if r.request_id == rid && r.error_status == 0 {
                    if let IpAddr::V4(ip) = from.ip() {
                        let descr = String::from_utf8_lossy(&r.value).to_string();
                        if !found.iter().any(|(f, _)| *f == ip) {
                            found.push((ip, descr));
                        }
                    }
                }
            }
        }
    }
    found
}

/// Canal de controle via SNMP: o comando vai codificado no próprio OID.
pub struct SnmpCtrlChannel {
    pub ip: Ipv4Addr,
    pub community: String,
}

impl SnmpCtrlChannel {
    pub fn new(ip: Ipv4Addr) -> Self {
        Self {
            ip,
            community: "public".to_string(),
        }
    }
}

impl CtrlChannel for SnmpCtrlChannel {
    fn send(&mut self, command: &[u8]) -> Option<Vec<u8>> {
        let oid = format!(
            "{}.{}",
            OID_EPSON_CTRL,
            command
                .iter()
                .map(|b| b.to_string())
                .collect::<Vec<_>>()
                .join(".")
        );
        get(self.ip, &oid, &self.community, Duration::from_secs(3), 1).map(|r| r.value)
    }
}
