// SPDX-License-Identifier: AGPL-3.0-or-later
//! Atualização automática pelo GitHub Releases (repositório público).
//!
//! Fluxo: consulta a release mais recente, compara a versão, baixa o exe e o
//! arquivo `.sha256`, confere a integridade e só então troca o executável
//! (o antigo vira `.old` e é apagado na próxima abertura). Sem token nem
//! senha: o repositório é público e nenhum dado do usuário é enviado.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

pub const REPO_OWNER: &str = "Kaelzin875";
pub const REPO_NAME: &str = "ReprintReset";
#[cfg(not(feature = "win7"))]
pub const ASSET_EXE: &str = "ReprintResetRust.exe";
#[cfg(not(feature = "win7"))]
pub const ASSET_SHA256: &str = "ReprintResetRust.exe.sha256";
// O executável Windows 7 só se atualiza pelo asset Win7, nunca pelo
// principal (egui/OpenGL e APIs atuais), para não se quebrar sozinho.
#[cfg(feature = "win7")]
pub const ASSET_EXE: &str = "ReprintResetWin7.exe";
#[cfg(feature = "win7")]
pub const ASSET_SHA256: &str = "ReprintResetWin7.exe.sha256";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn latest_release_api_url() -> String {
    format!("https://api.github.com/repos/{REPO_OWNER}/{REPO_NAME}/releases/latest")
}

/// Identificação enviada em toda requisição HTTPS. A API do GitHub exige um
/// User-Agent válido; sem ele (ou genérico demais) responde HTTP 403.
pub const USER_AGENT: &str = concat!(
    "ReprintOS/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/Kaelzin875/ReprintReset)"
);

/// Cabeçalhos HTTP (um por linha, terminados em CRLF) para o host dado.
/// Na API do GitHub vão o Accept próprio e a versão da API; nos assets
/// (download do exe/.sha256) e demais hosts, `Accept: */*`. O User-Agent
/// explícito vai sempre, sem depender do parâmetro de sessão do WinHTTP.
pub fn build_http_headers(host: &str, content_type: Option<&str>) -> String {
    let mut headers = format!("User-Agent: {USER_AGENT}\r\n");
    if host.eq_ignore_ascii_case("api.github.com") {
        headers.push_str("Accept: application/vnd.github+json\r\n");
        headers.push_str("X-GitHub-Api-Version: 2022-11-28\r\n");
    } else {
        headers.push_str("Accept: */*\r\n");
    }
    if let Some(content_type) = content_type {
        headers.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    headers
}

/// Vale repetir a requisição na hora? Só falhas transitórias do servidor
/// (5xx). 403/429 (limite de consultas) e demais 4xx não melhoram com
/// repetição imediata — só pioram o limite; a próxima tentativa é no
/// ciclo seguinte da verificação automática.
pub fn http_status_retryable(status: u32) -> bool {
    (500..600).contains(&status)
}

/// Mensagem clara para resposta HTTP de erro, sem expor corpo/URL.
/// 403/429 do GitHub com sinal de limite de consultas (cabeçalho
/// `x-ratelimit-remaining: 0`, `Retry-After` ou texto "rate limit" no
/// corpo) vira aviso de espera, não de falta de internet.
pub fn classify_http_error(
    host: &str,
    status: u32,
    retry_after_secs: Option<u64>,
    rate_limit_remaining: Option<&str>,
    body: &str,
) -> String {
    let github = host.eq_ignore_ascii_case("api.github.com")
        || host.eq_ignore_ascii_case("github.com")
        || host.ends_with(".githubusercontent.com");
    let rate_limited = status == 429
        || (status == 403
            && (retry_after_secs.is_some()
                || rate_limit_remaining.map(str::trim) == Some("0")
                || body.to_ascii_lowercase().contains("rate limit")));
    if rate_limited {
        let espera = match retry_after_secs {
            Some(secs) if secs >= 120 => {
                format!(" Tente de novo em cerca de {} minutos.", secs / 60)
            }
            Some(secs) if secs > 0 => format!(" Tente de novo em cerca de {secs} segundos."),
            _ => " Tente de novo mais tarde.".to_string(),
        };
        let quem = if github { "O GitHub" } else { "O servidor" };
        return format!(
            "{quem} limitou temporariamente as consultas de atualização \
             (HTTP {status}).{espera} O programa continua funcionando \
             normalmente e tentará de novo sozinho."
        );
    }
    if status == 403 && github {
        return "O GitHub recusou a consulta de atualização (HTTP 403). \
                Tente de novo mais tarde; o programa continua funcionando \
                normalmente."
            .to_string();
    }
    format!("servidor respondeu HTTP {status}")
}

/// Cliente HTTP mínimo (GET). No Windows usa WinHTTP; nos testes, um simulado.
pub trait HttpClient {
    fn get(&mut self, url: &str) -> Result<Vec<u8>, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub parts: [u64; 3],
    pub pre: Vec<String>,
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().trim_start_matches('v');
        let (core, pre) = match text.split_once('-') {
            Some((c, p)) => (c, p.split('.').map(|s| s.to_string()).collect()),
            None => (text, Vec::new()),
        };
        let mut parts = [0u64; 3];
        let mut count = 0;
        for piece in core.split('.') {
            if count >= 3 {
                return None;
            }
            parts[count] = piece.parse().ok()?;
            count += 1;
        }
        if count == 0 {
            return None;
        }
        Some(Self { parts, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.parts.cmp(&other.parts) {
            Ordering::Equal => {}
            ord => return ord,
        }
        // Sem pré-release é mais novo que com pré-release (2.0.0 > 2.0.0-alpha.2).
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(other.pre.iter()) {
                    let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        _ => a.cmp(b),
                    };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        }
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub exe_url: String,
    pub sha256_url: String,
}

/// Extrai tag e URLs dos assets do JSON da API do GitHub, sem dependência de
/// parser JSON: procura os campos conhecidos e desfaz os escapes básicos.
pub fn parse_release_json(json: &str) -> Option<Release> {
    let tag = json_string_field(json, "tag_name")?;
    let version = Version::parse(&tag)?;
    let exe_url = asset_url(json, ASSET_EXE)?;
    let sha256_url = asset_url(json, ASSET_SHA256)?;
    Some(Release {
        tag,
        version,
        exe_url,
        sha256_url,
    })
}

fn json_string_field(json: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\"");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    parse_json_string(rest)
}

fn asset_url(json: &str, asset_name: &str) -> Option<String> {
    // Cada asset é um objeto com "name" e, depois, "browser_download_url".
    let mut search_from = 0;
    loop {
        let name_pos = json[search_from..].find("\"name\"")? + search_from;
        let name = json_string_field(&json[name_pos..], "name")?;
        if name == asset_name {
            return json_string_field(&json[name_pos..], "browser_download_url");
        }
        search_from = name_pos + 6;
    }
}

fn parse_json_string(text: &str) -> Option<String> {
    let mut chars = text.chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '/' => out.push('/'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    out.push(char::from_u32(code)?);
                }
                _ => return None,
            },
            c => out.push(c),
        }
    }
    None
}

pub fn check_latest(
    client: &mut dyn HttpClient,
    api_url: &str,
    current: &Version,
) -> Result<Option<Release>, String> {
    let body = client.get(api_url)?;
    let text = String::from_utf8_lossy(&body);
    let release = parse_release_json(&text)
        .ok_or_else(|| "resposta do GitHub sem release válida".to_string())?;
    if release.version > *current {
        Ok(Some(release))
    } else {
        Ok(None)
    }
}

/// Intervalo da verificação automática enquanto o programa fica aberto.
pub const AUTO_CHECK_INTERVAL_SECS: u64 = 15 * 60;

/// Agendamento da atualização automática, com relógio injetado (segundos
/// monotônicos desde a abertura) para poder testar sem esperar de verdade.
///
/// Regras: a primeira verificação é devida já na abertura; depois, uma a
/// cada [`AUTO_CHECK_INTERVAL_SECS`] contados do início da anterior; nunca
/// duas ao mesmo tempo. Versão nova é instalada sozinha, sem confirmação,
/// assim que o programa estiver ocioso. A versão já instalada nesta sessão
/// (aguardando reiniciar) não é instalada de novo; uma ainda mais nova, sim.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoUpdateSchedule {
    last_started_secs: Option<u64>,
    checking: bool,
    installed_tag: Option<String>,
}

impl AutoUpdateSchedule {
    pub fn new() -> Self {
        Self::default()
    }

    /// Já é hora de verificar automaticamente?
    pub fn should_check(&self, now_secs: u64) -> bool {
        if self.checking {
            return false;
        }
        match self.last_started_secs {
            None => true,
            Some(last) => now_secs >= last.saturating_add(AUTO_CHECK_INTERVAL_SECS),
        }
    }

    pub fn is_checking(&self) -> bool {
        self.checking
    }

    /// Marca o início de uma verificação (automática ou manual). Devolve
    /// `false`, sem marcar nada, se já houver uma em andamento. Uma
    /// verificação manual também reinicia a contagem dos 15 minutos.
    pub fn begin_check(&mut self, now_secs: u64) -> bool {
        if self.checking {
            return false;
        }
        self.checking = true;
        self.last_started_secs = Some(now_secs);
        true
    }

    pub fn finish_check(&mut self) {
        self.checking = false;
    }

    /// Registra a versão instalada automaticamente nesta sessão, para não
    /// baixá-la de novo no próximo ciclo enquanto aguarda reiniciar.
    pub fn mark_installed(&mut self, tag: &str) {
        self.installed_tag = Some(tag.to_string());
    }

    pub fn installed_tag(&self) -> Option<&str> {
        self.installed_tag.as_deref()
    }
}

/// O que fazer com o resultado de uma verificação automática: silêncio
/// (sem versão nova, erro de rede — tenta no próximo ciclo — ou versão já
/// instalada aguardando reiniciar), instalar agora (programa ocioso) ou
/// aguardar o programa ficar ocioso para instalar sem confirmação.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoUpdateDecision {
    Silent,
    Install(Release),
    WaitUntilIdle(Release),
}

pub fn decide_auto_update(
    result: &Result<Option<Release>, String>,
    can_install_now: bool,
    installed_tag: Option<&str>,
) -> AutoUpdateDecision {
    match result {
        Ok(Some(release)) if installed_tag != Some(release.tag.as_str()) => {
            if can_install_now {
                AutoUpdateDecision::Install(release.clone())
            } else {
                AutoUpdateDecision::WaitUntilIdle(release.clone())
            }
        }
        _ => AutoUpdateDecision::Silent,
    }
}

/// O que fazer depois de instalar a atualização: reiniciar sozinho, sem
/// pedir confirmação e de forma discreta, ou aguardar. Nunca reinicia no
/// meio de operação/limpeza nem com diálogo de segurança aberto. Formulário
/// de OS não salvo não bloqueia se o rascunho já foi preservado em arquivo
/// local (restaurado ao reabrir); se não deu para preservar, aguarda.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartDecision {
    RestartNow,
    WaitUntilIdle,
    WaitForUnsavedForm,
}

pub fn decide_restart(
    busy: bool,
    dialog_open: bool,
    unsaved_form: bool,
    draft_preserved: bool,
) -> RestartDecision {
    if busy || dialog_open {
        RestartDecision::WaitUntilIdle
    } else if unsaved_form && !draft_preserved {
        RestartDecision::WaitForUnsavedForm
    } else {
        RestartDecision::RestartNow
    }
}

/// Baixa, confere o SHA-256 e troca o executável. Devolve o caminho do antigo.
pub fn download_and_install(
    client: &mut dyn HttpClient,
    release: &Release,
    current_exe: &Path,
) -> Result<PathBuf, String> {
    let exe_bytes = client.get(&release.exe_url)?;
    if exe_bytes.len() < 2 || &exe_bytes[..2] != b"MZ" {
        return Err("arquivo baixado não é um executável Windows válido".into());
    }
    let sha_text = String::from_utf8_lossy(&client.get(&release.sha256_url)?).to_string();
    let expected = parse_sha256_file(&sha_text)
        .ok_or_else(|| "arquivo .sha256 da release está inválido".to_string())?;
    let actual = sha256_hex(&exe_bytes);
    if actual != expected {
        return Err(format!(
            "SHA-256 não confere (esperado {expected}, baixado {actual}); atualização cancelada"
        ));
    }

    let new_path = sibling_with_suffix(current_exe, ".new");
    let old_path = sibling_with_suffix(current_exe, ".old");
    std::fs::write(&new_path, &exe_bytes).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&old_path);
    std::fs::rename(current_exe, &old_path).map_err(|e| {
        let _ = std::fs::remove_file(&new_path);
        format!("não consegui renomear o executável atual: {e}")
    })?;
    if let Err(e) = std::fs::rename(&new_path, current_exe) {
        // Rollback: volta o executável antigo para o lugar.
        let _ = std::fs::rename(&old_path, current_exe);
        return Err(format!("não consegui instalar a atualização: {e}"));
    }
    Ok(old_path)
}

/// Apaga o `.old` deixado pela atualização anterior (chamar na abertura).
pub fn cleanup_old_exe(current_exe: &Path) {
    let _ = std::fs::remove_file(sibling_with_suffix(current_exe, ".old"));
    let _ = std::fs::remove_file(sibling_with_suffix(current_exe, ".new"));
}

fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "ReprintResetRust.exe".to_string());
    name.push_str(suffix);
    path.with_file_name(name)
}

pub fn parse_sha256_file(text: &str) -> Option<String> {
    let first = text.split_whitespace().next()?;
    if first.len() == 64 && first.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(first.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 (FIPS 180-4), implementação própria para não trazer dependências.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (hi, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *hi = hi.wrapping_add(v);
        }
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// Cliente HTTPS real: WinHTTP no Windows; `curl` nos outros sistemas (dev).
pub struct SystemHttpClient;

impl HttpClient for SystemHttpClient {
    fn get(&mut self, url: &str) -> Result<Vec<u8>, String> {
        #[cfg(windows)]
        {
            crate::windows_http::get(url)
        }
        #[cfg(not(windows))]
        {
            let host = url
                .strip_prefix("https://")
                .and_then(|rest| rest.split('/').next())
                .unwrap_or("");
            let mut args: Vec<String> = vec!["-fsSL".to_string()];
            for header in build_http_headers(host, None).lines() {
                args.push("-H".to_string());
                args.push(header.to_string());
            }
            args.push(url.to_string());
            let out = std::process::Command::new("curl")
                .args(&args)
                .output()
                .map_err(|e| format!("curl indisponível: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "download falhou: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            Ok(out.stdout)
        }
    }
}
