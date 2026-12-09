// SPDX-License-Identifier: AGPL-3.0-or-later
//! Notificação opcional ao terminar a limpeza, principalmente por bot do
//! Telegram (BotFather), com webhook genérico como alternativa.
//!
//! Segurança: nenhuma credencial fica no código/repositório. Token do bot,
//! chat ID e URL de webhook ficam só no arquivo privado local
//! `Documentos\Reprint Reset\notificacao.txt`, fora do GitHub (`.gitignore`),
//! e nunca são escritos no registro nem incluídos em erros. Sem
//! configuração, nada é enviado e nenhum erro é mostrado. A mensagem padrão
//! não leva serial nem dados de cliente: só modelo, força/grupo e resultado.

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
    /// Token do bot do Telegram (BotFather). Nunca registrar/logar.
    pub telegram_token: String,
    /// Chat ID do Telegram (número, negativo para grupo, ou @canal).
    pub telegram_chat_id: String,
    /// Mensagem personalizável do Telegram; vazia usa a padrão.
    pub telegram_message: String,
}

pub const DEFAULT_TELEGRAM_MESSAGE: &str =
    "Reprint Reset: limpeza {resultado} na Epson {modelo} (força {forca}, {grupo}).";

impl Default for NotifyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            method: "GET".into(),
            url: String::new(),
            body_template: String::new(),
            telegram_token: String::new(),
            telegram_chat_id: String::new(),
            telegram_message: String::new(),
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
    /// Preenche os placeholders {modelo} {forca} {grupo} {resultado}.
    pub fn render(&self, template: &str) -> String {
        let model = if self.model.trim().is_empty() {
            "modelo não informado"
        } else {
            self.model.trim()
        };
        template
            .replace("{modelo}", model)
            .replace("{forca}", &self.strength)
            .replace("{grupo}", &self.group)
            .replace("{resultado}", &self.result)
    }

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
     # Telegram (recomendado): preencha pela aba Cabeça do programa ou aqui.\n\
     # Nunca compartilhe o token do bot.\n\
     ativado=nao\n\
     telegram_token=\n\
     telegram_chat_id=\n\
     telegram_mensagem=Reprint Reset: limpeza {resultado} na Epson {modelo} (força {forca}, {grupo}).\n\
     # Webhook genérico (alternativa, usado só se o Telegram não estiver completo):\n\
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
            "telegram_token" => config.telegram_token = value.to_string(),
            "telegram_chat_id" | "chat_id" => config.telegram_chat_id = value.to_string(),
            "telegram_mensagem" | "telegram_message" | "mensagem" => {
                config.telegram_message = value.to_string()
            }
            _ => {}
        }
    }
    let has_telegram_fields =
        !config.telegram_token.is_empty() || !config.telegram_chat_id.is_empty();
    let has_webhook = !config.url.is_empty() && is_allowed_url(&config.url);
    if !has_telegram_fields && !has_webhook {
        return None;
    }
    if !has_webhook {
        config.url.clear();
    }
    if config.method != "GET" && config.method != "POST" {
        config.method = "GET".into();
    }
    Some(config)
}

impl NotifyConfig {
    pub fn telegram_complete(&self) -> bool {
        valid_telegram_token(&self.telegram_token) && valid_chat_id(&self.telegram_chat_id)
    }
}

fn valid_telegram_token(token: &str) -> bool {
    // Formato do BotFather: <id numérico>:<segredo>. Não validar o segredo,
    // só a forma, para não rejeitar tokens futuros.
    let Some((id, secret)) = token.trim().split_once(':') else {
        return false;
    };
    !id.is_empty()
        && id.chars().all(|c| c.is_ascii_digit())
        && secret.len() >= 10
        && secret
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn valid_chat_id(chat_id: &str) -> bool {
    let chat_id = chat_id.trim();
    !chat_id.is_empty()
        && chat_id.len() <= 64
        && chat_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '@'))
}

fn single_line(value: &str) -> String {
    value.replace(['\r', '\n'], " ").trim().to_string()
}

/// Salva a configuração do Telegram no arquivo privado local, preservando o
/// webhook genérico já configurado. Token/chat ID nunca vão para o registro.
pub fn save_telegram_config(
    folder: &Path,
    enabled: bool,
    token: &str,
    chat_id: &str,
    message: &str,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let path = config_path(folder);
    let previous = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| parse_config(&text))
        .unwrap_or_default();
    let message = single_line(message);
    let text = format!(
        "# Notificação ao terminar a limpeza (arquivo privado, fora do GitHub)\n\
         # Nunca compartilhe o token do bot.\n\
         ativado={}\n\
         telegram_token={}\n\
         telegram_chat_id={}\n\
         telegram_mensagem={}\n\
         metodo={}\n\
         url={}\n\
         corpo={}\n",
        if enabled { "sim" } else { "nao" },
        single_line(token),
        single_line(chat_id),
        if message.is_empty() {
            DEFAULT_TELEGRAM_MESSAGE.to_string()
        } else {
            message
        },
        previous.method,
        previous.url,
        previous.body_template,
    );
    std::fs::write(&path, text)?;
    Ok(path)
}

/// Monta o POST para a API do Telegram. A URL contém o token: nunca logar.
pub fn build_telegram_request(config: &NotifyConfig, notice: &CleaningNotice) -> NotifyRequest {
    let template = if config.telegram_message.trim().is_empty() {
        DEFAULT_TELEGRAM_MESSAGE
    } else {
        config.telegram_message.trim()
    };
    let text = notice.render(template);
    NotifyRequest {
        method: "POST".into(),
        url: format!(
            "https://api.telegram.org/bot{}/sendMessage",
            config.telegram_token.trim()
        ),
        body: Some(format!(
            "{{\"chat_id\":{},\"text\":{}}}",
            json_string(config.telegram_chat_id.trim()),
            json_string(&text)
        )),
        content_type: Some("application/json".into()),
    }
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
    if config.telegram_complete() {
        return send_request(&build_telegram_request(config, notice));
    }
    if config.url.is_empty() {
        return Err("notificação do Telegram incompleta: confira token e chat ID".to_string());
    }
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
