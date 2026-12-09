// SPDX-License-Identifier: AGPL-3.0-or-later
//! Operações de alto nível: ler/zerar contadores, restaurar backup e dump da EEPROM.

use crate::discovery::{
    redact_serial, sanitize_serial, serial_from_ieee1284, serial_from_usb_instance,
};
use crate::epson::{parse_ieee1284, CtrlChannel, EpsonPrinter};
use crate::modeldb::{normalize, CounterCell, ModelSpec};
use std::collections::HashMap;
use std::fmt;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnKind {
    Usb,
    Network,
}

#[derive(Debug, Clone)]
pub struct DeviceEntry {
    pub kind: ConnKind,
    pub usb_path: Option<String>,
    pub ip: Option<Ipv4Addr>,
    pub id1284: Option<String>,
    pub descr: Option<String>,
    /// Nome da impressora instalada no Windows, quando veio do registro.
    pub installed_name: Option<String>,
    /// Host de rede (nome) quando o IP veio de resolução/porta instalada.
    pub host: Option<String>,
    /// Número de série para exibição na tela. Nunca vai para log/backup.
    pub serial: Option<String>,
}

impl DeviceEntry {
    pub fn network(ip: Ipv4Addr) -> Self {
        Self {
            kind: ConnKind::Network,
            usb_path: None,
            ip: Some(ip),
            id1284: None,
            descr: None,
            installed_name: None,
            host: None,
            serial: None,
        }
    }
    pub fn usb(path: String, id1284: Option<String>) -> Self {
        Self {
            kind: ConnKind::Usb,
            usb_path: Some(path),
            ip: None,
            id1284,
            descr: None,
            installed_name: None,
            host: None,
            serial: None,
        }
    }
    pub fn model_name(&self) -> String {
        if let Some(id) = &self.id1284 {
            if let Some(mdl) = parse_ieee1284(id).get("MDL") {
                if !mdl.is_empty() {
                    return normalize(mdl);
                }
            }
        }
        let from_descr = normalize(self.descr.as_deref().unwrap_or(""));
        if !from_descr.is_empty() {
            return from_descr;
        }
        normalize(self.installed_name.as_deref().unwrap_or(""))
    }
    /// Número de série (exibição): campo próprio, IEEE 1284 ou instância USB.
    pub fn serial(&self) -> Option<String> {
        if let Some(serial) = self.serial.as_deref().and_then(sanitize_serial) {
            return Some(serial);
        }
        if let Some(id) = &self.id1284 {
            if let Some(serial) = serial_from_ieee1284(id) {
                return Some(serial);
            }
        }
        self.usb_path.as_deref().and_then(serial_from_usb_instance)
    }
    pub fn looks_epson(&self) -> bool {
        [
            self.id1284.as_deref(),
            self.descr.as_deref(),
            self.installed_name.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|s| s.to_ascii_uppercase().contains("EPSON"))
    }
}

impl fmt::Display for DeviceEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let model = self.model_name();
        let name = if let Some(installed) = &self.installed_name {
            installed.clone()
        } else if model.is_empty() {
            "Impressora desconhecida".to_string()
        } else {
            format!("EPSON {model}")
        };
        match self.kind {
            ConnKind::Usb => write!(f, "{name}  (USB)"),
            ConnKind::Network => write!(
                f,
                "{name}  (rede {})",
                self.ip
                    .map(|i| i.to_string())
                    .or_else(|| self.host.clone())
                    .unwrap_or_default()
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OperationResult {
    pub ok: bool,
    pub message: String,
    pub cells: Vec<CounterCell>,
    pub backup_file: Option<PathBuf>,
}

impl OperationResult {
    fn fail(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            cells: Vec::new(),
            backup_file: None,
        }
    }
}

pub fn read_counters(
    dev: &mut DeviceEntry,
    spec: &ModelSpec,
    channel: &mut dyn CtrlChannel,
    log: &dyn Fn(String),
) -> OperationResult {
    if !spec.can_read() {
        return OperationResult::fail("Este modelo não tem chave de leitura conhecida.");
    }
    let mut printer = EpsonPrinter::new(channel, spec, log);
    if dev.kind == ConnKind::Usb && dev.id1284.as_deref().unwrap_or("").is_empty() {
        dev.id1284 = printer.read_id_string();
        if let Some(id) = &dev.id1284 {
            log(format!("ID da impressora: {}", redact_serial(id)));
        }
    }
    let mut cells = spec.reset_plan();
    let mut ok = 0usize;
    for c in &mut cells {
        c.current = printer.read_eeprom(c.addr);
        if c.current.is_some() {
            ok += 1;
        }
    }
    log(format!("Lidos {ok} de {} endereços.", cells.len()));
    let success = ok == cells.len() && ok > 0;
    let message = if success {
        "Leitura concluída.".to_string()
    } else if ok == 0 {
        format!(
            "A impressora não respondeu à leitura. O modelo escolhido pode estar errado, ou a impressora bloqueia esse acesso{}.",
            if dev.kind == ConnKind::Network {
                " pela rede (tente por USB)"
            } else {
                ""
            }
        )
    } else {
        "Alguns endereços não puderam ser lidos.".to_string()
    };
    OperationResult {
        ok: success,
        message,
        cells,
        backup_file: None,
    }
}

pub fn reset_counters(
    dev: &DeviceEntry,
    spec: &ModelSpec,
    model_name: &str,
    channel: &mut dyn CtrlChannel,
    data_folder: &Path,
    timestamp: &str,
    log: &dyn Fn(String),
) -> OperationResult {
    if !spec.can_write() {
        return OperationResult::fail("Este modelo não tem chave de gravação conhecida.");
    }
    let mut printer = EpsonPrinter::new(channel, spec, log);
    let mut cells = spec.reset_plan();
    for c in &mut cells {
        c.current = printer.read_eeprom(c.addr);
    }
    if cells.is_empty() || cells.iter().any(|c| c.current.is_none()) {
        return OperationResult {
            ok: false,
            message: format!(
                "Cancelado: não foi possível ler todos os contadores antes de gravar. Nada foi alterado.{}",
                if dev.kind == ConnKind::Network {
                    " Tente por USB."
                } else {
                    ""
                }
            ),
            cells,
            backup_file: None,
        };
    }

    let backup_file = match save_backup(data_folder, model_name, dev, &cells, "backup", timestamp) {
        Ok(f) => {
            log(format!("Backup salvo em {}", f.display()));
            Some(f)
        }
        Err(e) => {
            return OperationResult {
                ok: false,
                message: format!(
                    "Cancelado: não consegui salvar o backup ({e}). Nada foi alterado."
                ),
                cells,
                backup_file: None,
            }
        }
    };

    let mut done: Vec<CounterCell> = Vec::new();
    for c in &cells {
        if c.current == Some(c.reset_value) {
            done.push(c.clone());
            continue;
        }
        log(format!(
            "Gravando 0x{:04X}: {:02X} -> {:02X}",
            c.addr,
            c.current.unwrap_or(0),
            c.reset_value
        ));
        if !printer.write_eeprom(c.addr, c.reset_value, true) {
            log("Falha na gravação. Restaurando os valores anteriores...".to_string());
            for d in done.iter().chain(std::iter::once(c)) {
                if let Some(v) = d.current {
                    printer.write_eeprom(d.addr, v, false);
                }
            }
            return OperationResult {
                ok: false,
                message: format!(
                    "A impressora recusou a gravação{}. Os valores anteriores foram restaurados.",
                    if dev.kind == ConnKind::Network {
                        ". Vários modelos (ex.: L3250/L3260) bloqueiam gravação pela rede: tente por USB"
                    } else {
                        ""
                    }
                ),
                cells,
                backup_file,
            };
        }
        done.push(c.clone());
    }

    for c in &mut cells {
        c.current = printer.read_eeprom(c.addr);
    }
    let success = cells.iter().all(|c| c.current == Some(c.reset_value));
    OperationResult {
        ok: success,
        message: if success {
            "Contadores zerados. Desligue a impressora, espere 10 segundos e ligue de novo."
                .to_string()
        } else {
            "Gravação concluída, mas a conferência final encontrou diferenças. Veja o registro."
                .to_string()
        },
        cells,
        backup_file,
    }
}

pub fn restore_backup(
    spec: &ModelSpec,
    values: &HashMap<u32, u8>,
    channel: &mut dyn CtrlChannel,
    log: &dyn Fn(String),
) -> OperationResult {
    if values.is_empty() {
        return OperationResult::fail("Arquivo de backup sem valores.");
    }
    if !spec.can_write() {
        return OperationResult::fail("Este modelo não tem chave de gravação conhecida.");
    }
    let mut printer = EpsonPrinter::new(channel, spec, log);
    let mut ok = 0usize;
    let mut addrs: Vec<u32> = values.keys().copied().collect();
    addrs.sort_unstable();
    for addr in &addrs {
        let value = values[addr];
        log(format!("Restaurando 0x{addr:04X} = {value:02X}"));
        if printer.write_eeprom(*addr, value, true) {
            ok += 1;
        }
    }
    OperationResult {
        ok: ok == values.len(),
        message: if ok == values.len() {
            "Backup restaurado.".to_string()
        } else {
            format!("Restaurados {ok} de {} endereços.", values.len())
        },
        cells: Vec::new(),
        backup_file: None,
    }
}

/// Dump de diagnóstico da EEPROM (somente leitura, 0x0000–0x01FF).
pub fn dump_eeprom(
    dev: &DeviceEntry,
    spec: &ModelSpec,
    model_name: &str,
    channel: &mut dyn CtrlChannel,
    data_folder: &Path,
    timestamp: &str,
    log: &dyn Fn(String),
) -> OperationResult {
    if !spec.can_read() {
        return OperationResult::fail("Este modelo não tem chave de leitura conhecida.");
    }
    let mut printer = EpsonPrinter::new(channel, spec, log);
    let mut cells = Vec::with_capacity(512);
    let mut ok = 0usize;
    for addr in 0..=0x01FFu32 {
        let mut c = CounterCell::new(addr, 0, "dump");
        c.current = printer.read_eeprom(addr);
        if c.current.is_some() {
            ok += 1;
        }
        cells.push(c);
        if addr % 128 == 127 {
            log(format!(
                "Dump: {} de 512 endereços lidos ({ok} ok)...",
                addr + 1
            ));
        }
    }
    let backup_file = save_backup(
        data_folder,
        model_name,
        dev,
        &cells,
        "dump_eeprom",
        timestamp,
    )
    .ok();
    let success = ok > 0;
    let message = if success {
        format!(
            "Dump salvo ({ok} de 512 endereços lidos) em {}",
            backup_file
                .as_ref()
                .map(|f| f.display().to_string())
                .unwrap_or_default()
        )
    } else {
        format!(
            "A impressora não respondeu à leitura da EEPROM. O modelo escolhido pode estar errado{}.",
            if dev.kind == ConnKind::Network {
                ", ou ela bloqueia esse acesso pela rede (tente por USB)"
            } else {
                ""
            }
        )
    };
    log(message.clone());
    OperationResult {
        ok: success,
        message,
        cells,
        backup_file,
    }
}

pub fn save_backup(
    data_folder: &Path,
    model: &str,
    dev: &DeviceEntry,
    cells: &[CounterCell],
    kind: &str,
    timestamp: &str,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(data_folder)?;
    let safe: String = model
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let file = data_folder.join(format!("{kind}_{safe}_{timestamp}.txt"));
    let mut text = String::new();
    text.push_str("# Reprint Reset - valores da EEPROM\n");
    text.push_str(&format!("# modelo={model}\n"));
    text.push_str(&format!("# conexao={dev}\n"));
    text.push_str(&format!(
        "# id={}\n",
        redact_serial(dev.id1284.as_deref().unwrap_or(""))
    ));
    text.push_str(&format!("# data={timestamp}\n"));
    text.push_str("# endereco=valor  (descricao)\n");
    for c in cells.iter().filter(|c| c.current.is_some()) {
        text.push_str(&format!(
            "0x{:04X}=0x{:02X}  # {}\n",
            c.addr,
            c.current.unwrap(),
            c.desc
        ));
    }
    std::fs::write(&file, text)?;
    Ok(file)
}

pub fn load_backup_text(text: &str) -> HashMap<u32, u8> {
    let mut d = HashMap::new();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some(eq) = line.find('=') else { continue };
        if eq == 0 {
            continue;
        }
        let (a, v) = (line[..eq].trim(), line[eq + 1..].trim());
        if let (Some(addr), Some(val)) = (parse_hex(a), parse_hex(v)) {
            if val <= 0xFF {
                d.insert(addr, val as u8);
            }
        }
    }
    d
}

fn parse_hex(s: &str) -> Option<u32> {
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .unwrap_or(s);
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}
