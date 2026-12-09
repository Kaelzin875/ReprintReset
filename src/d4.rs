// SPDX-License-Identifier: AGPL-3.0-or-later
//! IEEE 1284.4 ("D4") parcial: canal EPSON-CTRL ao lado do canal de impressão na USB.
//! Revisões 0x20 (padrão) e 0x10 (modelos antigos).

use crate::epson::CtrlChannel;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const ENTER_D4: &[u8] = b"\0\0\0\x1b\x01@EJL 1284.4\n@EJL\n@EJL\n";
const ENTER_D4_REPLY: &[u8] = &[0x00, 0x00, 0x00, 0x08, 0x01, 0x00, 0xC5, 0x00];
const READ_TIMEOUT: Duration = Duration::from_millis(1000);
const MAX_RX_BUFFER: usize = 1_000_000;

/// Fluxo bruto de bytes com a impressora (USB). Leitura devolve vazio se nada chegar.
pub trait RawDevice {
    fn write(&mut self, data: &[u8], timeout: Duration) -> std::io::Result<()>;
    fn read(&mut self, timeout: Duration) -> Vec<u8>;
}

#[derive(Debug, Clone)]
struct Packet {
    psid: u8,
    ssid: u8,
    credit: u8,
    payload: Vec<u8>,
}

impl Packet {
    fn cid(&self) -> u16 {
        ((self.psid as u16) << 8) | self.ssid as u16
    }
}

pub struct D4Link<D: RawDevice> {
    dev: D,
    log: Box<dyn FnMut(String)>,
    credit: HashMap<u16, i32>,
    rx: Vec<u8>,
    rev: u8,
    initialized: bool,
}

impl<D: RawDevice> D4Link<D> {
    pub fn new(dev: D, log: impl FnMut(String) + 'static) -> Self {
        Self {
            dev,
            log: Box::new(log),
            credit: HashMap::new(),
            rx: Vec::new(),
            rev: 0x20,
            initialized: false,
        }
    }

    fn credit(&self, cid: u16) -> i32 {
        self.credit.get(&cid).copied().unwrap_or(0)
    }
    fn add_credit(&mut self, cid: u16, n: i32) {
        let v = self.credit(cid).saturating_add(n);
        self.credit.insert(cid, v);
    }

    pub fn open(&mut self) -> std::io::Result<()> {
        self.dev.write(ENTER_D4, Duration::from_secs(3))?;
        let mut acc = Vec::new();
        for _ in 0..5 {
            acc.extend(self.dev.read(READ_TIMEOUT));
            if contains(&acc, ENTER_D4_REPLY) {
                break;
            }
        }
        if !contains(&acc, ENTER_D4_REPLY) {
            (self.log)(
                "  D4: sem resposta ao 'entrar em 1284.4' (talvez já esteja ativo); tentando Init"
                    .to_string(),
            );
        }
        if !self.init(0x20) {
            // Pode ter ficado uma sessão aberta (monitor de status da Epson): fecha e tenta de novo.
            self.try_exit();
            self.rx.clear();
            let rev = self.rev;
            if !self.init(rev) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "A impressora não aceitou o protocolo IEEE 1284.4 (Init).",
                ));
            }
        }
        self.initialized = true;
        Ok(())
    }

    fn init(&mut self, rev: u8) -> bool {
        let Some(r) = self.transact(0x00, &[rev], 0) else {
            return false;
        };
        let result = r.get(1).copied().unwrap_or(0xFF);
        let prev = r.get(2).copied().unwrap_or(rev);
        if result == 0x00 {
            self.rev = rev;
            return true;
        }
        if result == 0x02 && rev == 0x20 && prev == 0x10 {
            (self.log)(format!("  D4: impressora pede revisão 0x{prev:02X}"));
            self.rev = prev;
            return self.init(prev);
        }
        (self.log)(format!("  D4: Init recusado (código 0x{result:02X})"));
        false
    }

    pub fn open_channel(&mut self, sid: u8) -> std::io::Result<()> {
        let p: &[u8] = if self.rev == 0x10 {
            &[sid, sid, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
        } else {
            &[sid, sid, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00]
        };
        let r = self.transact(0x01, p, 1).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "D4: sem resposta ao abrir o canal de controle.",
            )
        })?;
        if r.len() > 1 && r[1] != 0x00 {
            (self.log)(format!("  D4: OpenChannel respondeu 0x{:02X}", r[1]));
        }
        Ok(())
    }

    pub fn close_channel(&mut self, sid: u8) {
        let p: &[u8] = if self.rev == 0x10 {
            &[sid, sid, 0x00]
        } else {
            &[sid, sid]
        };
        let _ = self.transact(0x02, p, 1);
    }

    /// Envia dados num canal e espera a resposta no mesmo canal.
    pub fn call(&mut self, sid: u8, data: &[u8]) -> Option<Vec<u8>> {
        let cid = ((sid as u16) << 8) | sid as u16;
        if !self.send_packet(data, sid, sid, 1, true) {
            return None;
        }
        let start = Instant::now();
        for _ in 0..7 {
            if start.elapsed() >= Duration::from_secs(8) {
                break;
            }
            let Some(pk) = self.read_packet() else {
                continue;
            };
            if pk.cid() == cid && !pk.payload.is_empty() {
                return Some(pk.payload);
            }
        }
        None
    }

    fn transact(&mut self, code: u8, args: &[u8], cost: i32) -> Option<Vec<u8>> {
        let mut payload = vec![code];
        payload.extend_from_slice(args);
        let is_credit = code == 0x03 || code == 0x04;
        if !self.send_packet(&payload, 0, 0, cost, !is_credit) {
            return None;
        }
        for _ in 0..8 {
            let Some(pk) = self.read_packet() else {
                continue;
            };
            if pk.cid() == 0 && pk.payload.first() == Some(&(code | 0x80)) {
                return Some(pk.payload);
            }
        }
        (self.log)(format!("  D4: sem resposta ao comando 0x{code:02X}"));
        None
    }

    fn send_packet(&mut self, payload: &[u8], psid: u8, ssid: u8, cost: i32, check: bool) -> bool {
        let cid = ((psid as u16) << 8) | ssid as u16;
        if check {
            for _ in 0..3 {
                if self.credit(cid) >= cost {
                    break;
                }
                let req: &[u8] = if self.rev == 0x10 {
                    &[psid, ssid, 0x00, 0x80, 0xFF, 0xFF]
                } else {
                    &[psid, ssid, 0x00, 0x00]
                };
                let req = req.to_vec();
                let _ = self.transact(0x04, &req, 1); // CreditRequest
            }
            if self.credit(cid) < cost {
                (self.log)(format!("  D4: sem crédito para enviar no canal {psid}"));
                return false;
            }
        }
        self.add_credit(cid, -cost);
        let len = 6 + payload.len();
        if len > u16::MAX as usize {
            return false;
        }
        let mut b = Vec::with_capacity(len);
        b.extend_from_slice(&[psid, ssid, (len >> 8) as u8, len as u8, 1, 0]);
        b.extend_from_slice(payload);
        self.dev.write(&b, Duration::from_secs(3)).is_ok()
    }

    /// Lê um pacote completo (junta pedaços de várias leituras USB).
    fn read_packet(&mut self) -> Option<Packet> {
        let start = Instant::now();
        loop {
            if self.rx.len() >= 6 {
                let len = ((self.rx[2] as usize) << 8) | self.rx[3] as usize;
                if len < 6 {
                    self.rx.clear();
                    return None; // lixo: descarta
                }
                if self.rx.len() >= len {
                    let pk = Packet {
                        psid: self.rx[0],
                        ssid: self.rx[1],
                        credit: self.rx[4],
                        payload: self.rx[6..len].to_vec(),
                    };
                    self.rx.drain(..len);
                    self.dispatch(&pk);
                    return Some(pk);
                }
            }
            if start.elapsed() > READ_TIMEOUT {
                return None;
            }
            let chunk = self.dev.read(READ_TIMEOUT);
            if chunk.is_empty() {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            self.rx.extend(chunk);
            if self.rx.len() > MAX_RX_BUFFER {
                self.rx.clear();
                return None;
            }
        }
    }

    fn dispatch(&mut self, p: &Packet) {
        self.add_credit(p.cid(), p.credit as i32);
        if p.cid() != 0 || p.payload.is_empty() {
            return;
        }
        let d = &p.payload;
        match d[0] {
            0x84 if d.len() >= 6 => {
                // CreditRequestReply: result sidP sidS addCredit(H)
                let cid = ((d[2] as u16) << 8) | d[3] as u16;
                self.add_credit(cid, ((d[4] as i32) << 8) | d[5] as i32);
            }
            0x7F if d.len() >= 4 => {
                (self.log)(format!(
                    "  D4: erro da impressora 0x{:02X} no canal {}",
                    d[3], d[1]
                ));
            }
            _ => {}
        }
    }

    fn try_exit(&mut self) {
        let _ = self.transact(0x08, &[], 1);
        self.credit.clear();
    }

    pub fn close(&mut self) {
        if self.initialized {
            self.try_exit();
            self.initialized = false;
        }
    }
}

impl<D: RawDevice> Drop for D4Link<D> {
    fn drop(&mut self) {
        self.close();
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// Canal EPSON-CTRL sobre um dispositivo bruto (USB/D4).
pub struct D4CtrlChannel<D: RawDevice> {
    d4: D4Link<D>,
    open: bool,
}

impl<D: RawDevice> D4CtrlChannel<D> {
    pub const CTRL_SOCKET: u8 = 0x02; // EPSON-CTRL

    pub fn new(dev: D, log: impl FnMut(String) + 'static) -> std::io::Result<Self> {
        let mut d4 = D4Link::new(dev, log);
        d4.open()?;
        d4.open_channel(Self::CTRL_SOCKET)?;
        Ok(Self { d4, open: true })
    }
}

impl<D: RawDevice> CtrlChannel for D4CtrlChannel<D> {
    fn send(&mut self, command: &[u8]) -> Option<Vec<u8>> {
        self.d4.call(Self::CTRL_SOCKET, command)
    }
}

impl<D: RawDevice> Drop for D4CtrlChannel<D> {
    fn drop(&mut self) {
        if self.open {
            self.d4.close_channel(Self::CTRL_SOCKET);
            self.open = false;
        }
        self.d4.close();
    }
}
