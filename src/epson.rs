// SPDX-License-Identifier: AGPL-3.0-or-later
//! Comandos EPSON-CTRL (USB/D4 ou SNMP): EEPROM, identificação e status.

use crate::modeldb::ModelSpec;
use std::collections::HashMap;

/// Canal de controle: envia um comando e devolve a resposta (None = sem resposta).
pub trait CtrlChannel {
    fn send(&mut self, command: &[u8]) -> Option<Vec<u8>>;
}

/// cmd (2 letras) + tamanho (uint16 LE) + payload.
pub fn encode(cmd: &[u8; 2], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(cmd);
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub struct EpsonPrinter<'a> {
    channel: &'a mut dyn CtrlChannel,
    pub spec: &'a ModelSpec,
    log: &'a dyn Fn(String),
}

impl<'a> EpsonPrinter<'a> {
    pub fn new(
        channel: &'a mut dyn CtrlChannel,
        spec: &'a ModelSpec,
        log: &'a dyn Fn(String),
    ) -> Self {
        Self { channel, spec, log }
    }

    /// Comando de fábrica "||": chave de leitura + letra + 2 bytes de verificação + dados.
    pub fn encode_factory(&self, letter: u8, data: &[u8]) -> Option<Vec<u8>> {
        let rkey = self.spec.rkey?;
        let c = letter;
        let mut p = vec![
            (rkey & 0xFF) as u8,
            (rkey >> 8) as u8,
            c,
            !c,
            ((c >> 1) & 0x7F) | ((c << 7) & 0x80),
        ];
        p.extend_from_slice(data);
        Some(encode(b"||", &p))
    }

    fn send(&mut self, msg: &[u8]) -> Option<String> {
        self.channel
            .send(msg)
            .map(|r| r.iter().map(|&b| b as char).collect())
    }

    /// Lê um byte da EEPROM. None = sem resposta válida (chave errada ou acesso bloqueado).
    pub fn read_eeprom(&mut self, addr: u32) -> Option<u8> {
        let msg = self.encode_factory(b'A', &addr_bytes(addr, self.spec.rlen))?;
        let resp = self.send(&msg);
        let parsed = resp.as_deref().and_then(parse_eeprom_reply);
        match parsed {
            Some((got, val)) if got == addr => Some(val),
            Some((got, _)) => {
                (self.log)(format!(
                    "  leitura 0x{addr:04X}: impressora respondeu endereço 0x{got:04X}"
                ));
                None
            }
            None => {
                (self.log)(format!(
                    "  leitura 0x{addr:04X}: resposta inválida {}",
                    printable(resp.as_deref())
                ));
                None
            }
        }
    }

    /// Grava um byte; confere lendo de novo (salvo verify=false, usado no rollback).
    pub fn write_eeprom(&mut self, addr: u32, value: u8, verify: bool) -> bool {
        let Some(wkey) = self.spec.wkey_bytes() else {
            return false;
        };
        let mut data = addr_bytes(addr, self.spec.wlen);
        data.push(value);
        data.extend_from_slice(&wkey);
        let Some(msg) = self.encode_factory(b'B', &data) else {
            return false;
        };
        let resp = self.send(&msg);
        if !resp.as_deref().map(|r| r.contains(":OK;")).unwrap_or(false) {
            (self.log)(format!(
                "  gravação 0x{addr:04X}={value:02X}: recusada {}",
                printable(resp.as_deref())
            ));
            return false;
        }
        if !verify {
            return true;
        }
        match self.read_eeprom(addr) {
            Some(back) if back == value => true,
            back => {
                (self.log)(format!(
                    "  gravação 0x{addr:04X}={value:02X}: conferência leu {}",
                    back.map(|b| format!("{b:02X}"))
                        .unwrap_or_else(|| "nada".to_string())
                ));
                false
            }
        }
    }

    /// String de identificação IEEE 1284 pelo comando "di".
    pub fn read_id_string(&mut self) -> Option<String> {
        let resp = self.send(&encode(b"di", &[0x01]))?;
        let idx = resp.find("@EJL ID")?;
        let rest = resp[idx + "@EJL ID".len()..]
            .trim_matches(|c| matches!(c, '\0' | '\r' | '\n' | ' '))
            .to_string();
        if rest.is_empty() {
            None
        } else {
            Some(rest)
        }
    }
}

fn addr_bytes(addr: u32, len: usize) -> Vec<u8> {
    if len == 1 {
        vec![addr as u8]
    } else {
        vec![(addr & 0xFF) as u8, ((addr >> 8) & 0xFF) as u8]
    }
}

/// Resposta típica: "@BDC PS\r\nEE:001C2A;" (endereço big-endian + valor).
pub fn parse_eeprom_reply(resp: &str) -> Option<(u32, u8)> {
    let start = resp.find("EE:")? + 3;
    let tail = &resp[start..];
    let end = tail.find(';')?;
    let hex = &tail[..end];
    if hex.len() < 4 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let (addr_hex, val_hex) = hex.split_at(hex.len() - 2);
    Some((
        u32::from_str_radix(addr_hex, 16).ok()?,
        u8::from_str_radix(val_hex, 16).ok()?,
    ))
}

pub fn printable(s: Option<&str>) -> String {
    match s {
        None => "(sem resposta)".to_string(),
        Some(s) => {
            let mut out = String::from("\"");
            for c in s.chars().take(120) {
                if (' '..'\x7f').contains(&c) {
                    out.push(c);
                } else {
                    out.push_str(&format!("\\x{:02X}", c as u32));
                }
            }
            out.push('"');
            out
        }
    }
}

pub fn parse_ieee1284(id: &str) -> HashMap<String, String> {
    let mut d = HashMap::new();
    for part in id.split(';') {
        let Some(i) = part.find(':') else { continue };
        if i == 0 {
            continue;
        }
        let mut k = part[..i].trim().to_uppercase();
        let v = part[i + 1..].trim().to_string();
        if k == "MANUFACTURER" {
            k = "MFG".to_string();
        }
        if k == "MODEL" {
            k = "MDL".to_string();
        }
        d.entry(k).or_insert(v);
    }
    d
}
