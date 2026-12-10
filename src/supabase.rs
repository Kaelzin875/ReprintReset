// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sincronização das OS com o Supabase da Reprint.
//!
//! Segurança: o app usa somente a *publishable key* do projeto, feita para
//! aplicativo desktop e limitada pelo Row Level Security. A secret key /
//! service_role nunca entra no app nem no repositório. O usuário entra uma
//! vez com e-mail/senha do Supabase Auth; a senha não é gravada. Só a sessão
//! (tokens de acesso/renovação) fica no arquivo privado de dados do usuário.
//!
//! O banco local continua sendo a fonte offline: salvar OS nunca depende de
//! internet. A sincronização faz upsert de todas as OS por
//! `owner_id + origem_id` (instalação + número), então repetir é seguro e
//! uma falha só deixa a sincronização pendente para a próxima tentativa.

use crate::os_store::{self, DeviceKind, OrderStatus, ServiceOrder};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROJECT_URL: &str = "https://wzkgceotkboghzyiwxli.supabase.co";
// Publishable key: pode ficar no código do app; quem protege os dados é o
// login do usuário + RLS no Supabase. Não confundir com a secret key.
pub const PUBLISHABLE_KEY: &str = "sb_publishable_3d68GTIuBIYm8BuGptXC1Q_FdtkgJ7M";
pub const SESSION_FILE_NAME: &str = "supabase_sessao.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub email: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_unix: u64,
    pub install_id: String,
    pub last_sync_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub email: String,
    pub last_sync_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub orders: usize,
    pub email: String,
}

/// Transporte HTTP injetável para testes com servidor simulado.
pub trait Transport {
    /// POST JSON; devolve (status HTTP, corpo) também em erro HTTP.
    fn post_json(&self, url: &str, body: &str, headers: &str) -> Result<(u16, String), String>;
}

pub struct SystemTransport;

impl Transport for SystemTransport {
    fn post_json(&self, url: &str, body: &str, headers: &str) -> Result<(u16, String), String> {
        #[cfg(windows)]
        {
            let response = crate::windows_http::request_with_headers(
                "POST",
                url,
                Some(body),
                Some("application/json"),
                headers,
            )?;
            Ok((
                response.status as u16,
                String::from_utf8_lossy(&response.body).into_owned(),
            ))
        }
        #[cfg(not(windows))]
        {
            let _ = (url, body, headers);
            Err("sincronização com o Supabase disponível no aplicativo Windows".to_string())
        }
    }
}

pub fn session_path(folder: &Path) -> PathBuf {
    folder.join(SESSION_FILE_NAME)
}

pub fn session_info(folder: &Path) -> Option<SessionInfo> {
    load_session(folder).map(|s| SessionInfo {
        email: s.email,
        last_sync_at: s.last_sync_at,
    })
}

pub fn load_session(folder: &Path) -> Option<Session> {
    let text = std::fs::read_to_string(session_path(folder)).ok()?;
    parse_session(&text)
}

fn parse_session(text: &str) -> Option<Session> {
    Some(Session {
        email: json_string_field(text, "email")?,
        access_token: json_string_field(text, "access_token")?,
        refresh_token: json_string_field(text, "refresh_token")?,
        expires_at_unix: json_u64_field(text, "expires_at_unix").unwrap_or(0),
        install_id: json_string_field(text, "install_id")?,
        last_sync_at: json_string_field(text, "last_sync_at").unwrap_or_default(),
    })
}

fn save_session(folder: &Path, session: &Session) -> Result<(), String> {
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("não consegui criar a pasta de dados: {e}"))?;
    let text = format!(
        "{{\"email\":{},\"access_token\":{},\"refresh_token\":{},\"expires_at_unix\":{},\"install_id\":{},\"last_sync_at\":{}}}\n",
        json_string(&session.email),
        json_string(&session.access_token),
        json_string(&session.refresh_token),
        session.expires_at_unix,
        json_string(&session.install_id),
        json_string(&session.last_sync_at),
    );
    let path = session_path(folder);
    let tmp = folder.join("supabase_sessao.json.tmp");
    {
        let mut file = std::fs::File::create(&tmp)
            .map_err(|e| format!("não consegui gravar a sessão do Supabase: {e}"))?;
        file.write_all(text.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("não consegui gravar a sessão do Supabase: {e}"))?;
    }
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("não consegui gravar a sessão do Supabase: {e}"))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn new_install_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mixed = nanos ^ ((std::process::id() as u128) << 64) ^ (nanos << 17);
    format!("{mixed:032x}")
}

fn auth_headers() -> String {
    format!("apikey: {PUBLISHABLE_KEY}\r\n")
}

fn rest_headers(access_token: &str) -> String {
    format!(
        "apikey: {PUBLISHABLE_KEY}\r\nAuthorization: Bearer {access_token}\r\nPrefer: resolution=merge-duplicates,return=minimal\r\n"
    )
}

fn parse_auth_response(
    status: u16,
    body: &str,
    email: &str,
    install_id: String,
    last_sync_at: String,
    now: u64,
) -> Result<Session, String> {
    if !(200..300).contains(&status) {
        return Err(match status {
            400 | 401 | 403 => {
                "Supabase recusou o login: confira e-mail e senha do usuário criado em Authentication.".to_string()
            }
            429 => "Supabase limitou as tentativas de login; aguarde um pouco e tente de novo.".to_string(),
            _ => format!("Supabase respondeu erro {status} no login; tente de novo."),
        });
    }
    let access_token = json_string_field(body, "access_token")
        .ok_or_else(|| "resposta de login do Supabase sem token de acesso".to_string())?;
    let refresh_token = json_string_field(body, "refresh_token")
        .ok_or_else(|| "resposta de login do Supabase sem token de renovação".to_string())?;
    let expires_in = json_u64_field(body, "expires_in").unwrap_or(3600);
    Ok(Session {
        email: email.trim().to_string(),
        access_token,
        refresh_token,
        expires_at_unix: now.saturating_add(expires_in),
        install_id,
        last_sync_at,
    })
}

pub fn login_with(
    folder: &Path,
    email: &str,
    password: &str,
    transport: &dyn Transport,
    now: u64,
) -> Result<Session, String> {
    let email = email.trim();
    if email.is_empty() || password.is_empty() {
        return Err("informe o e-mail e a senha do usuário do Supabase".to_string());
    }
    let previous = load_session(folder);
    let install_id = previous
        .as_ref()
        .map(|s| s.install_id.clone())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(new_install_id);
    let last_sync_at = previous.map(|s| s.last_sync_at).unwrap_or_default();
    let url = format!("{PROJECT_URL}/auth/v1/token?grant_type=password");
    let body = format!(
        "{{\"email\":{},\"password\":{}}}",
        json_string(email),
        json_string(password)
    );
    let (status, response) = transport.post_json(&url, &body, &auth_headers())?;
    let session = parse_auth_response(status, &response, email, install_id, last_sync_at, now)?;
    save_session(folder, &session)?;
    Ok(session)
}

fn refresh_with(
    folder: &Path,
    session: &Session,
    transport: &dyn Transport,
    now: u64,
) -> Result<Session, String> {
    let url = format!("{PROJECT_URL}/auth/v1/token?grant_type=refresh_token");
    let body = format!(
        "{{\"refresh_token\":{}}}",
        json_string(&session.refresh_token)
    );
    let (status, response) = transport.post_json(&url, &body, &auth_headers())?;
    let refreshed = parse_auth_response(
        status,
        &response,
        &session.email,
        session.install_id.clone(),
        session.last_sync_at.clone(),
        now,
    )
    .map_err(|_| {
        "a sessão do Supabase expirou; entre de novo com e-mail e senha na aba OS".to_string()
    })?;
    save_session(folder, &refreshed)?;
    Ok(refreshed)
}

/// JSON (array) enviado ao PostgREST. Inclui serial/observações porque o
/// banco do Supabase é privado e protegido por RLS; a visão de finanças
/// (`financas_os`) é quem exclui esses campos.
pub fn orders_payload(orders: &[ServiceOrder], install_id: &str) -> String {
    let mut out = String::from("[");
    for (i, order) in orders.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let description = if order.device.description.is_empty() {
            &order.printer.model
        } else {
            &order.device.description
        };
        let serial = if order.device.serial.is_empty() {
            &order.printer.serial
        } else {
            &order.device.serial
        };
        let code = if order.device.kind == DeviceKind::Impressora {
            ""
        } else {
            &order.device.code
        };
        let status = match order.status {
            OrderStatus::Aberta => "aberta",
            OrderStatus::Concluida => "concluida",
            OrderStatus::Entregue => "entregue",
        };
        let due = if order.due_date.is_empty() {
            "null".to_string()
        } else {
            json_string(&order.due_date)
        };
        out.push_str(&format!(
            "{{\"origem_id\":{},\"numero\":{},\"criada_em_local\":{},\"atualizada_em_local\":{},\"cliente_nome\":{},\"cliente_telefone\":{},\"dispositivo_tipo\":{},\"dispositivo_descricao\":{},\"dispositivo_codigo\":{},\"dispositivo_serial\":{},\"defeito\":{},\"servico\":{},\"observacoes\":{},\"valor_centavos\":{},\"pago_centavos\":{},\"vencimento\":{},\"status_os\":{}}}",
            json_string(&format!("{install_id}:{}", order.number)),
            order.number,
            json_string(&order.created_at),
            json_string(&order.created_at),
            json_string(&order.customer.name),
            json_string(&order.customer.phone),
            json_string(order.device.kind.as_str()),
            json_string(description),
            json_string(code),
            json_string(serial),
            json_string(&order.reported_defect),
            json_string(&order.service_done),
            json_string(&order.notes),
            order.value_cents,
            order.paid_cents,
            due,
            json_string(status),
        ));
    }
    out.push(']');
    out
}

fn post_orders(
    session: &Session,
    orders: &[ServiceOrder],
    transport: &dyn Transport,
) -> Result<u16, String> {
    if orders.is_empty() {
        return Ok(204);
    }
    let url = format!("{PROJECT_URL}/rest/v1/ordens_servico?on_conflict=owner_id,origem_id");
    let body = orders_payload(orders, &session.install_id);
    let (status, response) =
        transport.post_json(&url, &body, &rest_headers(&session.access_token))?;
    if (200..300).contains(&status) {
        return Ok(status);
    }
    if status == 401 {
        // Sinal para o chamador renovar a sessão e repetir uma vez.
        return Ok(status);
    }
    Err(match status {
        403 => "Supabase recusou gravar as OS (permissão/RLS). Confira se o SQL foi rodado inteiro.".to_string(),
        404 => "tabela ordens_servico não encontrada no Supabase; rode o SQL de criação no SQL Editor.".to_string(),
        429 => "Supabase limitou as requisições; a sincronização fica pendente para a próxima tentativa.".to_string(),
        _ if response.contains("PGRST205") || response.contains("42P01") => {
            "tabela ordens_servico não encontrada no Supabase; rode o SQL de criação no SQL Editor.".to_string()
        }
        _ => format!("Supabase respondeu erro {status} ao sincronizar; as OS continuam salvas no computador."),
    })
}

pub fn sync_with(
    folder: &Path,
    transport: &dyn Transport,
    now: u64,
    synced_at: &str,
) -> Result<SyncReport, String> {
    let mut session = load_session(folder)
        .ok_or_else(|| "entre no Supabase na aba OS para ativar a sincronização".to_string())?;
    if session.expires_at_unix <= now.saturating_add(60) {
        session = refresh_with(folder, &session, transport, now)?;
    }
    let db =
        os_store::load(folder).map_err(|e| format!("não consegui ler o banco local de OS: {e}"))?;
    let mut status = post_orders(&session, &db.orders, transport)?;
    if status == 401 {
        session = refresh_with(folder, &session, transport, now)?;
        status = post_orders(&session, &db.orders, transport)?;
        if status == 401 {
            return Err(
                "a sessão do Supabase expirou; entre de novo com e-mail e senha na aba OS"
                    .to_string(),
            );
        }
    }
    session.last_sync_at = synced_at.trim().to_string();
    save_session(folder, &session)?;
    Ok(SyncReport {
        orders: db.orders.len(),
        email: session.email,
    })
}

/// Sincroniza se já houver login salvo. Sem login: `Ok(None)`, sem erro e
/// sem enviar nada (a OS já está salva localmente).
pub fn sync_if_configured(folder: &Path, synced_at: &str) -> Result<Option<SyncReport>, String> {
    if load_session(folder).is_none() {
        return Ok(None);
    }
    sync_with(folder, &SystemTransport, now_unix(), synced_at).map(Some)
}

pub fn login_and_sync(
    folder: &Path,
    email: &str,
    password: &str,
    synced_at: &str,
) -> Result<SyncReport, String> {
    login_with(folder, email, password, &SystemTransport, now_unix())?;
    sync_with(folder, &SystemTransport, now_unix(), synced_at)
}

pub fn sync_now(folder: &Path, synced_at: &str) -> Result<SyncReport, String> {
    sync_with(folder, &SystemTransport, now_unix(), synced_at)
}

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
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

/// Extrai um campo string de um JSON (plano ou com objetos aninhados depois
/// dele), tolerando escapes. Suficiente para respostas do Auth e para o
/// arquivo de sessão gravado por este módulo.
fn json_string_field(text: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\"");
    let mut search_from = 0usize;
    while let Some(found) = text[search_from..].find(&needle) {
        let after_key = search_from + found + needle.len();
        let rest = text[after_key..].trim_start();
        if let Some(rest) = rest.strip_prefix(':') {
            let rest = rest.trim_start();
            if rest.starts_with('"') {
                return parse_json_string(rest);
            }
        }
        search_from = after_key;
    }
    None
}

fn json_u64_field(text: &str, field: &str) -> Option<u64> {
    let needle = format!("\"{field}\"");
    let found = text.find(&needle)?;
    let rest = text[found + needle.len()..]
        .trim_start()
        .strip_prefix(':')?;
    let rest = rest.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn parse_json_string(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.first() != Some(&'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = 1usize;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '"' => return Some(out),
            '\\' => {
                let esc = *chars.get(i)?;
                i += 1;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'u' => {
                        if i + 4 > chars.len() {
                            return None;
                        }
                        let hex: String = chars[i..i + 4].iter().collect();
                        i += 4;
                        let code = u32::from_str_radix(&hex, 16).ok()?;
                        if (0xD800..0xDC00).contains(&code) {
                            if chars.get(i) == Some(&'\\') && chars.get(i + 1) == Some(&'u') {
                                i += 2;
                                if i + 4 > chars.len() {
                                    return None;
                                }
                                let hex: String = chars[i..i + 4].iter().collect();
                                i += 4;
                                let low = u32::from_str_radix(&hex, 16).ok()?;
                                let combined =
                                    0x10000 + ((code - 0xD800) << 10) + low.saturating_sub(0xDC00);
                                out.push(char::from_u32(combined)?);
                            } else {
                                return None;
                            }
                        } else {
                            out.push(char::from_u32(code)?);
                        }
                    }
                    _ => return None,
                }
            }
            c => out.push(c),
        }
    }
    None
}
