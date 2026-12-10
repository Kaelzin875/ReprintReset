// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cabeçalhos HTTPS da atualização e classificação de HTTP 403/429:
//! a API do GitHub exige User-Agent válido e limita consultas sem login.

use reprint_reset::update::{
    build_http_headers, classify_http_error, http_status_retryable, USER_AGENT,
};

#[test]
fn api_do_github_recebe_user_agent_e_accept_proprios() {
    let headers = build_http_headers("api.github.com", None);
    assert!(headers.contains(&format!("User-Agent: {USER_AGENT}\r\n")));
    assert!(headers.contains("Accept: application/vnd.github+json\r\n"));
    assert!(headers.contains("X-GitHub-Api-Version: 2022-11-28\r\n"));
    assert!(USER_AGENT.starts_with("ReprintOS/"));
    assert!(USER_AGENT.contains("github.com/Kaelzin875/ReprintReset"));
}

#[test]
fn assets_recebem_accept_generico_e_user_agent() {
    for host in ["github.com", "objects.githubusercontent.com"] {
        let headers = build_http_headers(host, None);
        assert!(headers.contains(&format!("User-Agent: {USER_AGENT}\r\n")));
        assert!(headers.contains("Accept: */*\r\n"));
        assert!(!headers.contains("application/vnd.github+json"));
    }
}

#[test]
fn content_type_entra_quando_informado() {
    let headers = build_http_headers("api.telegram.org", Some("application/json"));
    assert!(headers.contains("Accept: */*\r\n"));
    assert!(headers.contains("Content-Type: application/json\r\n"));
}

#[test]
fn limite_de_consultas_403_vira_mensagem_clara() {
    let msg = classify_http_error(
        "api.github.com",
        403,
        None,
        Some("0"),
        "{\"message\":\"API rate limit exceeded\"}",
    );
    assert!(msg.contains("limitou temporariamente"));
    assert!(msg.contains("HTTP 403"));
    assert!(msg.contains("continua funcionando"));
    assert!(!msg.contains("Confira a internet"));
}

#[test]
fn retry_after_entra_na_mensagem() {
    let msg = classify_http_error("api.github.com", 429, Some(600), None, "");
    assert!(msg.contains("cerca de 10 minutos"));
}

#[test]
fn recusa_403_sem_limite_nao_culpa_a_internet() {
    let msg = classify_http_error("api.github.com", 403, None, Some("42"), "Forbidden");
    assert!(msg.contains("recusou a consulta"));
    assert!(!msg.contains("Confira a internet"));
}

#[test]
fn so_5xx_e_repetido_na_hora() {
    assert!(http_status_retryable(500));
    assert!(http_status_retryable(503));
    assert!(!http_status_retryable(403));
    assert!(!http_status_retryable(404));
    assert!(!http_status_retryable(429));
    assert_eq!(
        classify_http_error("api.github.com", 503, None, None, ""),
        "servidor respondeu HTTP 503"
    );
}
