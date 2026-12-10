// SPDX-License-Identifier: AGPL-3.0-or-later
//! Verificação/atualização automática: intervalo de 15 minutos e decisão
//! de instalar sozinho, com relógio simulado (segundos injetados).

use reprint_reset::update::{
    decide_auto_update, decide_restart, AutoUpdateDecision, AutoUpdateSchedule, Release,
    RestartDecision, Version, AUTO_CHECK_INTERVAL_SECS,
};

fn release(tag: &str) -> Release {
    Release {
        tag: tag.to_string(),
        version: Version::parse(tag).expect("versão válida"),
        exe_url: "https://example.invalid/ReprintResetRust.exe".to_string(),
        sha256_url: "https://example.invalid/ReprintResetRust.exe.sha256".to_string(),
    }
}

#[test]
fn verifica_ao_abrir_e_a_cada_15_minutos() {
    assert_eq!(AUTO_CHECK_INTERVAL_SECS, 15 * 60);
    let mut schedule = AutoUpdateSchedule::new();
    // Na abertura já é devida.
    assert!(schedule.should_check(0));
    assert!(schedule.begin_check(0));
    // Nunca duas verificações ao mesmo tempo.
    assert!(!schedule.should_check(0));
    assert!(!schedule.begin_check(10));
    schedule.finish_check();
    // Antes de 15 minutos, não; exatamente aos 15, sim.
    assert!(!schedule.should_check(AUTO_CHECK_INTERVAL_SECS - 1));
    assert!(schedule.should_check(AUTO_CHECK_INTERVAL_SECS));
    assert!(schedule.begin_check(AUTO_CHECK_INTERVAL_SECS));
    schedule.finish_check();
    assert!(!schedule.should_check(2 * AUTO_CHECK_INTERVAL_SECS - 1));
    assert!(schedule.should_check(2 * AUTO_CHECK_INTERVAL_SECS));
}

#[test]
fn verificacao_manual_reinicia_a_contagem() {
    let mut schedule = AutoUpdateSchedule::new();
    assert!(schedule.begin_check(0));
    schedule.finish_check();
    // Usuário clicou em "Buscar atualização" aos 10 minutos.
    assert!(schedule.begin_check(600));
    schedule.finish_check();
    assert!(!schedule.should_check(600 + AUTO_CHECK_INTERVAL_SECS - 1));
    assert!(schedule.should_check(600 + AUTO_CHECK_INTERVAL_SECS));
}

#[test]
fn instala_sozinho_quando_ocioso() {
    let nova = release("v2.0.4");
    let result = Ok(Some(nova.clone()));
    assert_eq!(
        decide_auto_update(&result, true, None),
        AutoUpdateDecision::Install(nova)
    );
}

#[test]
fn aguarda_operacao_terminar_para_instalar() {
    let nova = release("v2.0.4");
    let result = Ok(Some(nova.clone()));
    assert_eq!(
        decide_auto_update(&result, false, None),
        AutoUpdateDecision::WaitUntilIdle(nova)
    );
}

#[test]
fn silencio_sem_versao_nova_ou_com_erro_de_rede() {
    assert_eq!(
        decide_auto_update(&Ok(None), true, None),
        AutoUpdateDecision::Silent
    );
    let erro: Result<Option<Release>, String> = Err("sem rede".to_string());
    assert_eq!(
        decide_auto_update(&erro, true, None),
        AutoUpdateDecision::Silent
    );
    assert_eq!(
        decide_auto_update(&erro, false, None),
        AutoUpdateDecision::Silent
    );
}

#[test]
fn nao_reinstala_versao_ja_instalada_aguardando_reiniciar() {
    let mut schedule = AutoUpdateSchedule::new();
    schedule.mark_installed("v2.0.4");
    let mesma = Ok(Some(release("v2.0.4")));
    assert_eq!(
        decide_auto_update(&mesma, true, schedule.installed_tag()),
        AutoUpdateDecision::Silent
    );
    // Uma ainda mais nova, antes de reiniciar, instala normalmente.
    let mais_nova = release("v2.0.5");
    assert_eq!(
        decide_auto_update(&Ok(Some(mais_nova.clone())), true, schedule.installed_tag()),
        AutoUpdateDecision::Install(mais_nova)
    );
}

#[test]
fn reinicia_sozinho_quando_ocioso() {
    // Ocioso, sem diálogo e sem formulário pendente: reinicia sem confirmar.
    assert_eq!(
        decide_restart(false, false, false, false),
        RestartDecision::RestartNow
    );
    // Formulário de OS não salvo, mas rascunho preservado: reinicia e restaura.
    assert_eq!(
        decide_restart(false, false, true, true),
        RestartDecision::RestartNow
    );
}

#[test]
fn nao_reinicia_em_operacao_nem_com_dialogo() {
    assert_eq!(
        decide_restart(true, false, false, false),
        RestartDecision::WaitUntilIdle
    );
    assert_eq!(
        decide_restart(false, true, false, false),
        RestartDecision::WaitUntilIdle
    );
    // Nem com rascunho preservado durante a limpeza.
    assert_eq!(
        decide_restart(true, false, true, true),
        RestartDecision::WaitUntilIdle
    );
}

#[test]
fn nao_reinicia_perdendo_formulario_nao_preservado() {
    assert_eq!(
        decide_restart(false, false, true, false),
        RestartDecision::WaitForUnsavedForm
    );
}
