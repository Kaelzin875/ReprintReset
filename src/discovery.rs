// SPDX-License-Identifier: AGPL-3.0-or-later
//! Descoberta de impressoras e identificação, sem nada específico de Windows
//! neste arquivo: os parsers recebem os dados já lidos (registro, IEEE 1284,
//! instância USB, adaptadores de rede) e são testados com dados simulados.
//! A leitura do registro/adaptadores fica em `windows_discovery`.
//!
//! Privacidade: o número de série é só exibido na tela. Ele não entra no
//! registro (log) nem nos backups por padrão — ver `redact_serial`.

use crate::epson::parse_ieee1284;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;

// ---------------------------------------------------------- instaladas

/// Impressora instalada lida do registro (nome da chave + valores).
#[derive(Debug, Clone, Default)]
pub struct RegistryPrinter {
    pub name: String,
    pub driver: String,
    pub port: String,
}

/// Porta lida do registro: monitor (ex.: "Standard TCP/IP Port", "WSD Port"),
/// nome da porta e valores em texto.
#[derive(Debug, Clone, Default)]
pub struct RegistryPort {
    pub monitor: String,
    pub name: String,
    pub values: BTreeMap<String, String>,
}

/// Dispositivo WSD lido de Enum\SWD\DAFWSDProvider.
#[derive(Debug, Clone, Default)]
pub struct WsdDevice {
    pub name: String,
    pub location: String,
    pub instance_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstalledKind {
    TcpIp,
    Wsd,
    Usb,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPrinter {
    pub name: String,
    pub driver: String,
    pub port_name: String,
    pub kind: InstalledKind,
    /// IP ou nome de rede extraído da porta/WSD, quando houver.
    pub host: Option<String>,
    pub ip: Option<Ipv4Addr>,
}

impl InstalledPrinter {
    pub fn looks_epson(&self) -> bool {
        format!("{} {}", self.name, self.driver)
            .to_ascii_uppercase()
            .contains("EPSON")
    }
}

fn value_ci<'a>(values: &'a BTreeMap<String, String>, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        for (k, v) in values {
            if k.eq_ignore_ascii_case(key) && !v.trim().is_empty() {
                return Some(v.trim());
            }
        }
    }
    None
}

/// Extrai IP/host de um texto: URL ("http://192.168.0.25:5357/..."), IP solto
/// ou nome de rede simples. Devolve None para textos sem endereço aproveitável
/// (ex.: nome de porta WSD com GUID).
pub fn extract_host(text: &str) -> Option<String> {
    let text = text.trim().trim_matches('"');
    if text.is_empty() {
        return None;
    }
    // URL: fica só a autoridade (host[:porta]).
    let authority = match text.split_once("://") {
        Some((_, rest)) => rest.split(['/', '?', '#']).next().unwrap_or(""),
        None => text,
    };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: a manutenção usa IPv4; sem host aproveitável aqui.
        let _ = rest;
        return None;
    } else {
        authority.split(':').next().unwrap_or("").trim()
    };
    if host.is_empty() {
        return None;
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return Some(host.to_string());
    }
    if let Some(ip) = find_ipv4(host) {
        return Some(ip.to_string());
    }
    // Nome de rede: letras/números/hífen/ponto, sem GUID de porta WSD.
    let is_hostname = host.len() >= 2
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
        && host.chars().any(|c| c.is_ascii_alphabetic())
        && !host.to_ascii_uppercase().starts_with("WSD-");
    if is_hostname {
        Some(host.to_string())
    } else {
        // Última tentativa: um IPv4 embutido no texto (ex.: "IP_192.168.0.25").
        find_ipv4(text).map(|ip| ip.to_string())
    }
}

/// Acha o primeiro IPv4 válido embutido num texto.
pub fn find_ipv4(text: &str) -> Option<Ipv4Addr> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let candidate = text[start..i].trim_matches('.');
            if let Ok(ip) = candidate.parse::<Ipv4Addr>() {
                return Some(ip);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn guid_tokens(text: &str) -> Vec<String> {
    // GUIDs aparecem como {xxxxxxxx-xxxx-...} ou soltos no nome da porta WSD.
    let upper = text.to_ascii_uppercase();
    let mut out = Vec::new();
    let bytes = upper.as_bytes();
    let mut i = 0;
    while i + 36 <= bytes.len() {
        let slice = &upper[i..i + 36];
        let shape_ok = slice.chars().enumerate().all(|(j, c)| {
            if matches!(j, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        });
        if shape_ok {
            out.push(slice.to_string());
            i += 36;
        } else {
            i += 1;
        }
    }
    out
}

fn normalize_name(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_uppercase())
        .collect()
}

/// Junta impressoras + portas (+ dispositivos WSD) do registro e extrai o
/// IP/host de cada uma quando a porta guarda essa informação.
pub fn build_installed_printers(
    printers: &[RegistryPrinter],
    ports: &[RegistryPort],
    wsd_devices: &[WsdDevice],
) -> Vec<InstalledPrinter> {
    let mut out = Vec::new();
    for printer in printers {
        let port = ports
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&printer.port));
        let monitor = port.map(|p| p.monitor.as_str()).unwrap_or("");
        let port_upper = printer.port.to_ascii_uppercase();
        let kind = if monitor.to_ascii_uppercase().contains("TCP/IP")
            || port_upper.starts_with("IP_")
        {
            InstalledKind::TcpIp
        } else if monitor.to_ascii_uppercase().contains("WSD") || port_upper.starts_with("WSD") {
            InstalledKind::Wsd
        } else if monitor.to_ascii_uppercase().contains("USB") || port_upper.starts_with("USB") {
            InstalledKind::Usb
        } else {
            InstalledKind::Other
        };

        let mut host = None;
        if let Some(port) = port {
            host = value_ci(
                &port.values,
                &[
                    "IPAddress",
                    "HostName",
                    "Hostname",
                    "PrinterHostAddress",
                    "Location",
                    "LocationInformation",
                    "DeviceAddress",
                    "Address",
                    "URL",
                    "Url",
                ],
            )
            .and_then(extract_host);
        }
        if host.is_none() && kind == InstalledKind::TcpIp {
            host = extract_host(&printer.port);
        }
        if host.is_none() && kind == InstalledKind::Wsd {
            host = wsd_host_for(printer, wsd_devices);
        }
        let ip = host
            .as_deref()
            .and_then(|h| h.parse::<Ipv4Addr>().ok())
            .or_else(|| host.as_deref().and_then(find_ipv4));
        out.push(InstalledPrinter {
            name: printer.name.clone(),
            driver: printer.driver.clone(),
            port_name: printer.port.clone(),
            kind,
            host,
            ip,
        });
    }
    out
}

fn wsd_host_for(printer: &RegistryPrinter, devices: &[WsdDevice]) -> Option<String> {
    if devices.is_empty() {
        return None;
    }
    let port_guids = guid_tokens(&printer.port);
    let printer_name = normalize_name(&printer.name);
    let mut matched: Option<&WsdDevice> = None;
    for dev in devices {
        let dev_guids = guid_tokens(&format!("{} {}", dev.instance_id, dev.location));
        if !port_guids.is_empty() && port_guids.iter().any(|g| dev_guids.contains(g)) {
            matched = Some(dev);
            break;
        }
        let dev_name = normalize_name(&dev.name);
        if !dev_name.is_empty()
            && !printer_name.is_empty()
            && (printer_name.contains(&dev_name) || dev_name.contains(&printer_name))
        {
            matched = Some(dev);
            break;
        }
    }
    // Sem casamento claro, só usa se houver um único dispositivo WSD:
    // chutar entre vários poderia apontar para a impressora errada.
    let dev = matched.or_else(|| {
        if devices.len() == 1 {
            devices.first()
        } else {
            None
        }
    })?;
    extract_host(&dev.location)
}

// ---------------------------------------------------------- sub-redes

/// Broadcast dirigido de uma sub-rede IPv4 (ip | ~máscara).
pub fn broadcast_address(ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    let ip = u32::from(ip);
    let mask = u32::from(mask);
    // Máscara precisa ser contígua e deixar ao menos rede+host.
    let host_bits = (!mask).count_ones();
    if mask == 0 || host_bits == 0 || host_bits >= 31 {
        return None;
    }
    if mask.leading_ones() + host_bits != 32 {
        return None;
    }
    Some(Ipv4Addr::from(ip | !mask))
}

fn usable_interface(ip: Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && !ip.is_link_local()
}

/// Broadcasts de sub-rede a partir das interfaces (ip, máscara), sem repetir
/// e sem o broadcast global (que entra separado).
pub fn subnet_broadcasts(interfaces: &[(Ipv4Addr, Ipv4Addr)]) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = Vec::new();
    for (ip, mask) in interfaces {
        if !usable_interface(*ip) {
            continue;
        }
        if let Some(bc) = broadcast_address(*ip, *mask) {
            if bc != Ipv4Addr::BROADCAST && !out.contains(&bc) {
                out.push(bc);
            }
        }
    }
    out
}

/// Alvos da descoberta SNMP: broadcast global + broadcast de cada sub-rede.
pub fn broadcast_targets() -> Vec<Ipv4Addr> {
    let mut targets = vec![Ipv4Addr::BROADCAST];
    for bc in subnet_broadcasts(&local_interfaces()) {
        if !targets.contains(&bc) {
            targets.push(bc);
        }
    }
    targets
}

fn local_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    #[cfg(windows)]
    {
        crate::windows_discovery::adapter_ipv4_masks()
    }
    #[cfg(not(windows))]
    {
        // Sem dependências não há lista de interfaces na std: usa o IP local
        // da rota padrão (truque do UDP conectado, sem enviar nada) com /24,
        // que cobre a rede doméstica típica. No Windows vale a lista real.
        use std::net::UdpSocket;
        let Ok(udp) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
            return Vec::new();
        };
        if udp.connect((Ipv4Addr::new(8, 8, 8, 8), 80)).is_err() {
            return Vec::new();
        }
        match udp.local_addr() {
            Ok(addr) => match addr.ip() {
                std::net::IpAddr::V4(ip) => vec![(ip, Ipv4Addr::new(255, 255, 255, 0))],
                _ => Vec::new(),
            },
            Err(_) => Vec::new(),
        }
    }
}

// ---------------------------------------------------------- número de série

/// Limpa um candidato a número de série; rejeita vazios e placeholders.
pub fn sanitize_serial(raw: &str) -> Option<String> {
    let value = raw.trim().trim_matches('"').trim();
    if value.len() < 4 || value.len() > 64 {
        return None;
    }
    let upper = value.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "UNKNOWN" | "N/A" | "NA" | "NONE" | "NULL" | "0" | "00000000" | "DEFAULT"
    ) || upper.chars().all(|c| c == '0' || c == 'X' || c == '-')
    {
        return None;
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return None;
    }
    Some(value.to_string())
}

/// Serial dos campos SERN/SN/SERIALNUMBER da string IEEE 1284.
pub fn serial_from_ieee1284(id: &str) -> Option<String> {
    let fields = parse_ieee1284(id);
    for key in ["SERN", "SN", "SERIALNUMBER", "SERIAL NUMBER", "SERIAL"] {
        if let Some(value) = fields.get(key) {
            if let Some(serial) = sanitize_serial(value) {
                return Some(serial);
            }
        }
    }
    None
}

/// Serial do caminho/instância USB do Windows, ex.:
/// `\\?\usb#vid_04b8&pid_1148#X123456789#{28d78fad-...}` ou
/// `USB\VID_04B8&PID_1148\X123456789`.
/// Instância gerada pelo Windows (com `&`, ex.: `6&2f3a...&0&1`) não é serial.
pub fn serial_from_usb_instance(path: &str) -> Option<String> {
    let cleaned = path.replace('\\', "#");
    let parts: Vec<&str> = cleaned.split('#').filter(|p| !p.is_empty()).collect();
    // Procura o trecho depois do vid/pid e antes do GUID da interface.
    for (i, part) in parts.iter().enumerate() {
        let lower = part.to_ascii_lowercase();
        if lower.contains("vid_") && lower.contains("pid_") {
            if let Some(candidate) = parts.get(i + 1) {
                if candidate.contains('&') || candidate.starts_with('{') {
                    return None;
                }
                return decode_usb_serial_candidate(candidate);
            }
        }
    }
    None
}

/// Esconde o serial numa string IEEE 1284 para log/backup.
pub fn redact_serial(id: &str) -> String {
    let mut out = Vec::new();
    for part in id.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        match trimmed.split_once(':') {
            Some((key, _))
                if matches!(
                    key.trim().to_ascii_uppercase().as_str(),
                    "SERN" | "SN" | "SERIALNUMBER" | "SERIAL NUMBER" | "SERIAL"
                ) =>
            {
                out.push(format!("{}:[oculto]", key.trim()));
            }
            _ => out.push(trimmed.to_string()),
        }
    }
    out.join(";")
}

/// Decodifica um candidato a serial USB. Algumas impressoras expõem o
/// iSerialNumber como ASCII codificado em hexadecimal no instance ID
/// (ex.: `58313233343536373839` = `X123456789`). Só decodifica quando a
/// sequência é longa, par, toda hexadecimal e o resultado parece um serial
/// alfanumérico com letras e dígitos; caso contrário mantém o candidato.
pub fn decode_usb_serial_candidate(raw: &str) -> Option<String> {
    let candidate = sanitize_serial(raw)?;
    if candidate.len() >= 12
        && candidate.len() % 2 == 0
        && candidate.chars().all(|c| c.is_ascii_hexdigit())
    {
        let bytes: Option<Vec<u8>> = candidate
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let text = std::str::from_utf8(pair).ok()?;
                u8::from_str_radix(text, 16).ok()
            })
            .collect();
        if let Some(bytes) = bytes {
            if let Ok(decoded) = String::from_utf8(bytes) {
                if decoded.len() >= 6
                    && decoded.chars().all(|c| c.is_ascii_alphanumeric())
                    && decoded.chars().any(|c| c.is_ascii_alphabetic())
                    && decoded.chars().any(|c| c.is_ascii_digit())
                {
                    if let Some(serial) = sanitize_serial(&decoded) {
                        return Some(serial);
                    }
                }
            }
        }
    }
    Some(candidate)
}

/// Serial do instance ID de um devnode USB (normalmente o dispositivo pai,
/// ex.: `USB\VID_04B8&PID_1148\X123456789`). O último segmento é o
/// iSerialNumber quando o aparelho o informa. Instância gerada pelo Windows
/// (com `&`, ex.: `6&2f3a...&0&1` ou interface composta `...&MI_00\7&...`)
/// não é serial e é rejeitada.
pub fn serial_from_parent_instance(instance_id: &str) -> Option<String> {
    let candidate = instance_id
        .trim()
        .trim_matches('"')
        .rsplit(['\\', '#'])
        .next()?
        .trim();
    if candidate.is_empty() || candidate.contains('&') || candidate.starts_with('{') {
        return None;
    }
    // Evita confundir o próprio trecho VID/PID com serial quando o ID vem
    // truncado sem o segmento de instância.
    let lower = candidate.to_ascii_lowercase();
    if lower.contains("vid_") || lower.contains("pid_") || lower.contains("mi_") {
        return None;
    }
    decode_usb_serial_candidate(candidate)
}
