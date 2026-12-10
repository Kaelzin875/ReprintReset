// SPDX-License-Identifier: AGPL-3.0-or-later
//! GET HTTPS pelo WinHTTP do Windows (para a atualização automática).
//! Segue redirecionamentos HTTPS por padrão, como o download de assets do GitHub.

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

type Handle = *mut std::ffi::c_void;
const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_QUERY_CUSTOM: u32 = 65_535;
const WINHTTP_OPTION_SECURE_PROTOCOLS: u32 = 84;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS: u32 = 2;
const WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2: u32 = 0x0000_0800;
#[cfg(not(feature = "win7"))]
const WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3: u32 = 0x0000_2000;

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access_type: u32,
        proxy: *const u16,
        proxy_bypass: *const u16,
        flags: u32,
    ) -> Handle;
    fn WinHttpConnect(session: Handle, server: *const u16, port: u16, reserved: u32) -> Handle;
    fn WinHttpOpenRequest(
        connect: Handle,
        verb: *const u16,
        object: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept_types: *const *const u16,
        flags: u32,
    ) -> Handle;
    fn WinHttpSendRequest(
        request: Handle,
        headers: *const u16,
        headers_len: u32,
        optional: *mut std::ffi::c_void,
        optional_len: u32,
        total_len: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: Handle, reserved: *mut std::ffi::c_void) -> i32;
    fn WinHttpQueryHeaders(
        request: Handle,
        info_level: u32,
        name: *const u16,
        buffer: *mut std::ffi::c_void,
        buffer_len: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(request: Handle, buffer: *mut u8, buffer_len: u32, read: *mut u32) -> i32;
    fn WinHttpCloseHandle(handle: Handle) -> i32;
    fn WinHttpSetOption(
        handle: Handle,
        option: u32,
        buffer: *mut std::ffi::c_void,
        buffer_len: u32,
    ) -> i32;
    fn WinHttpSetTimeouts(
        handle: Handle,
        resolve: i32,
        connect: i32,
        send: i32,
        receive: i32,
    ) -> i32;
    fn GetLastError() -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

struct OwnedHandle(Handle);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

pub fn get(url: &str) -> Result<Vec<u8>, String> {
    request("GET", url, None, None)
}

/// GET condicional com `If-None-Match`: devolve status (200/304), ETag da
/// resposta e corpo (vazio em 304), para a verificação periódica não baixar
/// de novo a mesma release.
pub fn get_conditional(
    url: &str,
    etag: Option<&str>,
) -> Result<crate::update::HttpResponse, String> {
    let mut last_err = String::new();
    for attempt in 0..3 {
        match request_once("GET", url, None, None, etag, None, false) {
            Ok(response) => return Ok(response),
            Err(e) => {
                if e.final_message {
                    return Err(e.message);
                }
                let retryable = e.retryable;
                last_err = e.message;
                if !retryable || attempt == 2 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(800));
            }
        }
    }
    Err(format!(
        "requisição HTTPS falhou ({last_err}). Confira a internet e tente de novo."
    ))
}

/// Requisição HTTPS genérica (GET/POST) para atualização e notificação.
/// A URL nunca é incluída nas mensagens de erro (pode conter token).
pub fn request(
    method: &str,
    url: &str,
    body: Option<&str>,
    content_type: Option<&str>,
) -> Result<Vec<u8>, String> {
    // O download de asset do GitHub redireciona para outro host e às vezes a
    // primeira resposta vem inválida (erro 12152); tenta de novo antes de
    // desistir. HTTP 403/429 (limite de consultas) não é repetido na hora:
    // só pioraria o limite; a próxima tentativa é no ciclo seguinte.
    let mut last_err = String::new();
    for attempt in 0..3 {
        match request_once(method, url, body, content_type, None, None, false) {
            Ok(response) => return Ok(response.body),
            Err(e) => {
                if e.final_message {
                    return Err(e.message);
                }
                let retryable = e.retryable;
                last_err = e.message;
                if !retryable || attempt == 2 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(800));
            }
        }
    }
    Err(format!(
        "requisição HTTPS falhou ({last_err}). Confira a internet e tente de novo."
    ))
}

/// Requisição HTTPS com cabeçalhos extras (ex.: Supabase), devolvendo
/// status e corpo também em erro HTTP para o chamador decidir (401 = renovar
/// sessão). Uma tentativa só: quem chama decide se repete. Os cabeçalhos
/// extras nunca são incluídos em mensagens de erro.
pub fn request_with_headers(
    method: &str,
    url: &str,
    body: Option<&str>,
    content_type: Option<&str>,
    extra_headers: &str,
) -> Result<crate::update::HttpResponse, String> {
    request_once(
        method,
        url,
        body,
        content_type,
        None,
        Some(extra_headers),
        true,
    )
    .map_err(|e| {
        if e.final_message {
            e.message
        } else {
            format!(
                "requisição HTTPS falhou ({}). Confira a internet e tente de novo.",
                e.message
            )
        }
    })
}

struct RequestError {
    message: String,
    retryable: bool,
    final_message: bool,
}

impl From<String> for RequestError {
    fn from(message: String) -> Self {
        Self {
            message,
            retryable: true,
            final_message: false,
        }
    }
}

fn request_once(
    method: &str,
    url: &str,
    body: Option<&str>,
    content_type: Option<&str>,
    etag: Option<&str>,
    extra_headers: Option<&str>,
    allow_error_status: bool,
) -> Result<crate::update::HttpResponse, RequestError> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| RequestError::from("atualização só aceita HTTPS".to_string()))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        return Err(RequestError::from(
            "URL de atualização inválida".to_string(),
        ));
    }
    unsafe {
        let session = OwnedHandle(WinHttpOpen(
            wide(crate::update::USER_AGENT).as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(RequestError::from(format!(
                "WinHttpOpen falhou ({})",
                GetLastError()
            )));
        }
        // No Windows 7 o WinHTTP não conhece TLS 1.3: pede só TLS 1.2
        // (exige as atualizações do sistema; sem elas, degrada com erro
        // de rede tratado, sem travar o programa).
        #[cfg(feature = "win7")]
        let protocols = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        #[cfg(not(feature = "win7"))]
        let protocols = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        WinHttpSetOption(
            session.0,
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            &protocols as *const u32 as *mut std::ffi::c_void,
            4,
        );
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 60_000);
        let connect = OwnedHandle(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0));
        if connect.0.is_null() {
            return Err(RequestError::from(format!(
                "WinHttpConnect falhou ({})",
                GetLastError()
            )));
        }
        let request = OwnedHandle(WinHttpOpenRequest(
            connect.0,
            wide(method).as_ptr(),
            wide(path).as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(RequestError::from(format!(
                "WinHttpOpenRequest falhou ({})",
                GetLastError()
            )));
        }
        let redirect = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &redirect as *const u32 as *mut std::ffi::c_void,
            4,
        );
        // User-Agent explícito no cabeçalho (a API do GitHub exige e
        // responde 403 sem ele), Accept próprio na API e */* nos assets.
        let mut header_text =
            crate::update::build_http_headers_conditional(host, content_type, etag);
        if let Some(extra) = extra_headers {
            if !extra.is_empty() {
                header_text.push_str(extra);
                if !header_text.ends_with("\r\n") {
                    header_text.push_str("\r\n");
                }
            }
        }
        let headers = wide(&header_text);
        let body_bytes = body.unwrap_or("").as_bytes();
        if WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            u32::MAX, // -1: calcula o tamanho
            if body_bytes.is_empty() {
                std::ptr::null_mut()
            } else {
                body_bytes.as_ptr() as *mut std::ffi::c_void
            },
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        ) == 0
        {
            return Err(RequestError::from(format!(
                "WinHttpSendRequest falhou ({})",
                GetLastError()
            )));
        }
        if WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0 {
            return Err(RequestError::from(format!(
                "WinHttpReceiveResponse falhou ({})",
                GetLastError()
            )));
        }
        let mut status: u32 = 0;
        let mut status_len = 4u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut std::ffi::c_void,
            &mut status_len,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(RequestError::from(format!(
                "WinHttpQueryHeaders falhou ({})",
                GetLastError()
            )));
        }
        let response_etag = query_custom_header(request.0, "ETag");
        if status == 304 {
            return Ok(crate::update::HttpResponse {
                status,
                etag: response_etag,
                body: Vec::new(),
            });
        }
        if !(200..300).contains(&status) && !allow_error_status {
            // Lê um pedaço do corpo só para reconhecer limite de consultas
            // do GitHub; o corpo nunca é mostrado ao usuário.
            let retry_after = query_custom_header(request.0, "Retry-After")
                .and_then(|v| v.trim().parse::<u64>().ok());
            let remaining = query_custom_header(request.0, "x-ratelimit-remaining");
            let mut snippet = Vec::new();
            let mut buf = [0u8; 4096];
            while snippet.len() < 64 * 1024 {
                let mut read: u32 = 0;
                if WinHttpReadData(request.0, buf.as_mut_ptr(), buf.len() as u32, &mut read) == 0
                    || read == 0
                {
                    break;
                }
                snippet.extend_from_slice(&buf[..read as usize]);
            }
            let message = crate::update::classify_http_error(
                host,
                status,
                retry_after,
                remaining.as_deref(),
                &String::from_utf8_lossy(&snippet),
            );
            return Err(RequestError {
                final_message: status == 403 || status == 429,
                retryable: crate::update::http_status_retryable(status),
                message,
            });
        }
        let mut body = Vec::new();
        let mut buf = [0u8; 16384];
        loop {
            let mut read: u32 = 0;
            if WinHttpReadData(request.0, buf.as_mut_ptr(), buf.len() as u32, &mut read) == 0 {
                return Err(RequestError::from(format!(
                    "WinHttpReadData falhou ({})",
                    GetLastError()
                )));
            }
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
            if body.len() > 64 * 1024 * 1024 {
                return Err(RequestError::from(
                    "download grande demais; atualização cancelada".to_string(),
                ));
            }
        }
        Ok(crate::update::HttpResponse {
            status,
            etag: response_etag,
            body,
        })
    }
}

/// Lê um cabeçalho de resposta pelo nome (ex.: Retry-After), se existir.
fn query_custom_header(request: Handle, name: &str) -> Option<String> {
    unsafe {
        let mut buffer = [0u16; 256];
        let mut len = (buffer.len() * 2) as u32;
        if WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_CUSTOM,
            wide(name).as_ptr(),
            buffer.as_mut_ptr() as *mut std::ffi::c_void,
            &mut len,
            std::ptr::null_mut(),
        ) == 0
        {
            return None;
        }
        let units = (len as usize / 2).min(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..units]))
    }
}
