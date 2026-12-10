// SPDX-License-Identifier: AGPL-3.0-or-later
//! Auditoria de qualidade: cache condicional (ETag), backoff da verificação
//! automática, rotação de log e robustez de parsers/instalação.

use reprint_reset::app_ops::{append_log_file, LOG_MAX_BYTES};
use reprint_reset::update::{
    build_http_headers_conditional, check_latest_cached, download_and_install, parse_release_json,
    AutoUpdateSchedule, HttpClient, HttpResponse, Release, ReleaseCache, Version,
    AUTO_CHECK_INTERVAL_SECS, AUTO_CHECK_MAX_BACKOFF_SECS,
};
use std::collections::VecDeque;
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprint-quality-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn release_json(tag: &str) -> Vec<u8> {
    format!(
        r#"{{"tag_name":"{tag}","assets":[{{"name":"ReprintResetRust.exe","browser_download_url":"https://example.invalid/exe"}},{{"name":"ReprintResetRust.exe.sha256","browser_download_url":"https://example.invalid/sha"}}]}}"#
    )
    .into_bytes()
}

struct FakeClient {
    responses: VecDeque<HttpResponse>,
    etags_sent: Vec<Option<String>>,
}

impl HttpClient for FakeClient {
    fn get(&mut self, _url: &str) -> Result<Vec<u8>, String> {
        Ok(self
            .responses
            .pop_front()
            .map(|r| r.body)
            .unwrap_or_default())
    }
    fn get_conditional(&mut self, _url: &str, etag: Option<&str>) -> Result<HttpResponse, String> {
        self.etags_sent.push(etag.map(|e| e.to_string()));
        self.responses
            .pop_front()
            .ok_or_else(|| "sem resposta simulada".to_string())
    }
}

#[test]
fn etag_evita_baixar_release_de_novo() {
    let current = Version::parse("2.1.2").expect("versão");
    let mut cache = ReleaseCache::default();
    let mut client = FakeClient {
        responses: VecDeque::from([
            HttpResponse {
                status: 200,
                etag: Some("\"abc123\"".to_string()),
                body: release_json("v2.2.0"),
            },
            HttpResponse {
                status: 304,
                etag: Some("\"abc123\"".to_string()),
                body: Vec::new(),
            },
        ]),
        etags_sent: Vec::new(),
    };
    let first = check_latest_cached(
        &mut client,
        "https://api.github.com/x",
        &current,
        &mut cache,
    )
    .expect("primeira consulta");
    assert_eq!(first.map(|r| r.tag), Some("v2.2.0".to_string()));
    // Segunda consulta manda o ETag e reaproveita o corpo no 304.
    let second = check_latest_cached(
        &mut client,
        "https://api.github.com/x",
        &current,
        &mut cache,
    )
    .expect("consulta condicional");
    assert_eq!(second.map(|r| r.tag), Some("v2.2.0".to_string()));
    assert_eq!(
        client.etags_sent,
        vec![None, Some("\"abc123\"".to_string())]
    );
}

#[test]
fn cache_roundtrip_e_corrompido() {
    let cache = ReleaseCache {
        etag: Some("\"xyz\"".to_string()),
        body: release_json("v2.2.0"),
    };
    assert_eq!(ReleaseCache::from_bytes(&cache.to_bytes()), Some(cache));
    assert_eq!(ReleaseCache::from_bytes(b"sem-quebra"), None);
    assert_eq!(ReleaseCache::from_bytes(b"etag\n"), None);
    assert_eq!(ReleaseCache::from_bytes(b""), None);
}

#[test]
fn cabecalho_condicional_so_com_etag() {
    let with = build_http_headers_conditional("api.github.com", None, Some("\"abc\""));
    assert!(with.contains("If-None-Match: \"abc\"\r\n"));
    assert!(with.contains("User-Agent: ReprintOS/"));
    let without = build_http_headers_conditional("api.github.com", None, None);
    assert!(!without.contains("If-None-Match"));
    let empty = build_http_headers_conditional("api.github.com", None, Some("  "));
    assert!(!empty.contains("If-None-Match"));
}

#[test]
fn backoff_dobra_em_falha_e_reseta_em_sucesso() {
    let mut schedule = AutoUpdateSchedule::new();
    assert!(schedule.begin_check(0));
    schedule.finish_check_result(0, false);
    assert_eq!(schedule.consecutive_failures(), 1);
    // Primeira falha: próximo ciclo normal (15 min).
    assert!(!schedule.should_check(AUTO_CHECK_INTERVAL_SECS - 1));
    assert!(schedule.should_check(AUTO_CHECK_INTERVAL_SECS));
    assert!(schedule.begin_check(AUTO_CHECK_INTERVAL_SECS));
    schedule.finish_check_result(AUTO_CHECK_INTERVAL_SECS, false);
    // Segunda falha seguida: 30 minutos.
    let next = AUTO_CHECK_INTERVAL_SECS + 2 * AUTO_CHECK_INTERVAL_SECS;
    assert!(!schedule.should_check(next - 1));
    assert!(schedule.should_check(next));
    // Sucesso reseta para 15 minutos.
    assert!(schedule.begin_check(next));
    schedule.finish_check_result(next, true);
    assert_eq!(schedule.consecutive_failures(), 0);
    assert!(schedule.should_check(next + AUTO_CHECK_INTERVAL_SECS));
    // Muitas falhas: teto de 6 horas, sem estourar.
    let mut t = next + AUTO_CHECK_INTERVAL_SECS;
    for _ in 0..30 {
        assert!(schedule.begin_check(t));
        schedule.finish_check_result(t, false);
        t += AUTO_CHECK_MAX_BACKOFF_SECS;
    }
    assert!(schedule.should_check(t));
}

#[test]
fn log_rotaciona_ao_passar_do_teto() {
    let dir = temp_dir("log");
    let path = dir.join("registro.log");
    std::fs::write(&path, vec![b'x'; (LOG_MAX_BYTES + 1) as usize]).expect("log grande");
    append_log_file(&dir, "linha nova");
    assert!(dir.join("registro.log.old").exists());
    let current = std::fs::read_to_string(&path).expect("log novo");
    assert!(current.contains("linha nova"));
    assert!(current.len() < 1024);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parsers_de_versao_e_release_aguentam_lixo() {
    assert!(Version::parse("").is_none());
    assert!(Version::parse("v").is_none());
    assert!(Version::parse("1.2.3.4").is_none());
    assert!(Version::parse("a.b.c").is_none());
    assert!(Version::parse("999999999999999999999.0.0").is_none());
    assert!(parse_release_json("{}").is_none());
    assert!(parse_release_json("não é json").is_none());
    assert!(parse_release_json(r#"{"tag_name":"v2.2.0","assets":[]}"#).is_none());
}

struct StaticClient(VecDeque<Vec<u8>>);
impl HttpClient for StaticClient {
    fn get(&mut self, _url: &str) -> Result<Vec<u8>, String> {
        self.0.pop_front().ok_or_else(|| "sem resposta".to_string())
    }
}

#[test]
fn sha_errado_nao_troca_executavel() {
    let dir = temp_dir("sha");
    let exe = dir.join("ReprintResetRust.exe");
    std::fs::write(&exe, b"MZoriginal").expect("exe original");
    let release = Release {
        tag: "v9.9.9".to_string(),
        version: Version::parse("9.9.9").expect("versão"),
        exe_url: "https://example.invalid/exe".to_string(),
        sha256_url: "https://example.invalid/sha".to_string(),
    };
    let mut client = StaticClient(VecDeque::from([
        b"MZnovo".to_vec(),
        format!("{}  ReprintResetRust.exe", "0".repeat(64)).into_bytes(),
    ]));
    assert!(download_and_install(&mut client, &release, &exe).is_err());
    assert_eq!(std::fs::read(&exe).expect("exe intacto"), b"MZoriginal");
    assert!(!dir.join("ReprintResetRust.exe.new").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
