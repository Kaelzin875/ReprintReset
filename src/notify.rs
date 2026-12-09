// SPDX-License-Identifier: AGPL-3.0-or-later
//! Notificação opcional ao terminar a limpeza (ex.: WhatsApp via webhook).
//!
//! Segurança: nenhuma credencial fica no código/repositório. A URL do
//! webhook (que pode conter token de serviços tipo CallMeBot/Twilio ou de uma
//! automação própria) fica só no arquivo privado local
//! `Documentos\Reprint Reset\notificacao.txt`, fora do GitHub (`.gitignore`).
//! A URL nunca é escrita no registro. Sem configuração, nada é enviado e
//! nenhum erro é mostrado. A mensagem padrão não leva serial nem dados de
//! cliente: só modelo, força/grupo e resultado.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const NOTIFY_FILE_NAME: &str = "notificacao.txt";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyConfig {
    pub enabled: bool,
    pub method: String,
    pub url: String,
    /// Corpo opcional para POST; vazio usa JSON `{"text":"..."}`.
    pub body_template: String,
}

impl Default for NotifyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            method: "GET".into(),
            url: String::new(),
            body_template: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleaningNotice {
    pub model: String,
    pub strength: String,
    pub group: String,
    pub result: String,
}

impl CleaningNotice {
    pub fn message(&self) -> String {
        format!(
            "Reprint Reset: limpeza {} na Epson {} (força {}, {}).",
            self.result,
            if self.model.trim().is_empty() {
                "modelo não informado"
            } else {
                self.model.trim()
            },
            self.strength,
            self.group
        )
    }
}

pub fn config_path(folder: &Path) -> PathBuf {
    folder.join(NOTIFY_FILE_NAME)
}

/// Modelo de configuração criado localmente pelo botão da GUI. O usuário cola
/// a URL do serviço dele nesse arquivo privado; nada disso vai para o chat
/// nem para o repositório.
pub fn config_template() -> &'static str {
    "# Notificação ao terminar a limpeza (arquivo privado, fora do GitHub)\n\
     # 1) Troque ativado para sim\n\
     # 2) Cole a URL HTTPS do seu webhook (CallMeBot, Twilio ou automação própria)\n\
     #    Use {mensagem} onde o texto deve entrar (será codificado para URL).\n\
     #    Exemplo de formato: https://api.callmebot.com/whatsapp.php?phone=SEU_NUMERO&text={mensagem}&apikey=SUA_CHAVE\n\
     # 3) metodo: GET ou POST. No POST, corpo vazio envia JSON {\"text\":\"...\"};\n\
     #    ou defina corpo com {mensagem} (sem codificação de URL).\n\
     ativado=nao\n\
     metodo=GET\n\
     url=\n\
     corpo=\n"
}

pub fn ensure_config_template(folder: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let path = config_path(folder);
    if !path.exists() {
        std::fs::write(&path, config_template())?;
    }
    Ok(path)
}

/// Liga/desliga no arquivo local preservando URL/corpo já configurados.
pub fn set_enabled(folder: &Path, enabled: bool) -> std::io::Result<PathBuf> {
    let path = ensure_config_template(folder)?;
    let text = std::fs::read_to_string(&path)?;
    let mut found = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| {
            if line
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("ativado=")
            {
                found = true;
                format!("ativado={}", if enabled { "sim" } else { "nao" })
            } else {
                line.to_string()
            }
        })
        .collect();
    if !found {
        lines.push(format!("ativado={}", if enabled { "sim" } else { "nao" }));
    }
    std::fs::write(&path, lines.join("\n") + "\n")?;
    Ok(path)
}

/// Lê a configuração local. Ausente/inválida = `None` (não envia, sem erro).
pub fn load_config(folder: &Path) -> Option<NotifyConfig> {
    let text = std::fs::read_to_string(config_path(folder)).ok()?;
    parse_config(&text)
}

pub fn parse_config(text: &str) -> Option<NotifyConfig> {
    let mut config = NotifyConfig::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "ativado" | "enabled" => {
                config.enabled = matches!(
                    value.to_ascii_lowercase().as_str(),
                    "sim" | "s" | "true" | "1" | "yes"
                );
            }
            "metodo" | "method" => config.method = value.to_ascii_uppercase(),
            "url" => config.url = value.to_string(),
            "corpo" | "body" => config.body_template = value.to_string(),
            _ => {}
        }
    }
    if config.url.is_empty() || !is_allowed_url(&config.url) {
        return None;
    }
    if config.method != "GET" && config.method != "POST" {
        config.method = "GET".into();
    }
    Some(config)
}

fn is_allowed_url(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1")
        || url.starts_with("http://localhost")
}

pub fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn fill_template(template: &str, notice: &CleaningNotice, url_encode: bool) -> String {
    let message = notice.message();
    let encode = |value: &str| {
        if url_encode {
            percent_encode(value)
        } else {
            value.to_string()
        }
    };
    template
        .replace("{mensagem}", &encode(&message))
        .replace("{modelo}", &encode(&notice.model))
        .replace("{forca}", &encode(&notice.strength))
        .replace("{grupo}", &encode(&notice.group))
        .replace("{resultado}", &encode(&notice.result))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyRequest {
    pub method: String,
    pub url: String,
    pub body: Option<String>,
    pub content_type: Option<String>,
}

pub fn build_request(config: &NotifyConfig, notice: &CleaningNotice) -> NotifyRequest {
    let mut url = fill_template(&config.url, notice, true);
    if config.method == "GET" && !config.url.contains("{mensagem}") {
        let separator = if url.contains('?') { '&' } else { '?' };
        url = format!("{url}{separator}text={}", percent_encode(&notice.message()));
    }
    let (body, content_type) = if config.method == "POST" {
        if config.body_template.trim().is_empty() {
            (
                Some(format!("{{\"text\":{}}}", json_string(&notice.message()))),
                Some("application/json".to_string()),
            )
        } else {
            (
                Some(fill_template(&config.body_template, notice, false)),
                Some("application/x-www-form-urlencoded".to_string()),
            )
        }
    } else {
        (None, None)
    };
    NotifyRequest {
        method: config.method.clone(),
        url,
        body,
        content_type,
    }
}

fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Envia se houver configuração ativa. Sem configuração: `Ok(false)`, sem
/// erro e sem enviar nada. Erros nunca incluem a URL (pode conter token).
pub fn send_if_configured(folder: &Path, notice: &CleaningNotice) -> Result<bool, String> {
    let Some(config) = load_config(folder) else {
        return Ok(false);
    };
    if !config.enabled {
        return Ok(false);
    }
    send(&config, notice)?;
    Ok(true)
}

pub fn send(config: &NotifyConfig, notice: &CleaningNotice) -> Result<(), String> {
    let request = build_request(config, notice);
    send_request(&request)
}

pub fn send_request(request: &NotifyRequest) -> Result<(), String> {
    if request.url.starts_with("http://127.0.0.1") || request.url.starts_with("http://localhost") {
        return send_plain_http(request);
    }
    #[cfg(windows)]
    {
        crate::windows_http::request(
            &request.method,
            &request.url,
            request.body.as_deref(),
            request.content_type.as_deref(),
        )
        .map(|_| ())
        .map_err(|_| {
            "não consegui enviar a notificação (confira internet e configuração)".to_string()
        })
    }
    #[cfg(not(windows))]
    {
        let mut command = std::process::Command::new("curl");
        command.args(["-fsS", "-X", &request.method]);
        if let Some(content_type) = &request.content_type {
            command.args(["-H", &format!("Content-Type: {content_type}")]);
        }
        if let Some(body) = &request.body {
            command.args(["--data-binary", body]);
        }
        let out = command
            .arg(&request.url)
            .output()
            .map_err(|_| "não consegui enviar a notificação".to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err("não consegui enviar a notificação (confira internet e configuração)".into())
        }
    }
}

/// HTTP simples só para servidor local de teste (127.0.0.1/localhost).
fn send_plain_http(request: &NotifyRequest) -> Result<(), String> {
    let rest = request
        .url
        .strip_prefix("http://")
        .ok_or("URL de notificação inválida")?;
    let (host_port, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let mut stream = TcpStream::connect(host_port)
        .map_err(|_| "não consegui conectar no servidor de notificação".to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
    let body = request.body.as_deref().unwrap_or("");
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
        request.method,
        path,
        host_port,
        body.len()
    );
    if let Some(content_type) = &request.content_type {
        head.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(body.as_bytes()))
        .map_err(|_| "falha ao enviar a notificação".to_string())?;
    let mut response = String::new();
    let mut buf = [0u8; 1024];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                response.push_str(&String::from_utf8_lossy(&buf[..n]));
                if response.contains("\r\n") {
                    break;
                }
            }
            Err(_) if !response.is_empty() => break,
            Err(_) => return Err("sem resposta do servidor de notificação".into()),
        }
    }
    let status: u32 = response
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(format!("servidor de notificação respondeu HTTP {status}"))
    }
}
