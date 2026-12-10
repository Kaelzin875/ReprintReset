// SPDX-License-Identifier: AGPL-3.0-or-later
//! Testes da interface gráfica guiada com impressora simulada: estado/botões,
//! validação das travas e sequência de limpezas/teste sem hardware.

use reprint_reset::app_ops::{
    run_cleaning_sequence, run_nozzle_check, PrinterIo, SequenceCallbacks, SequenceConfig,
    SequenceOutcome,
};
use reprint_reset::gui_state::{
    counter_situation, model_support_text, parse_ip, parse_u32_field, power_checklist_text,
    read_key, strength_info, translate_desc, validate_cleaning_plan, CleaningPlan, GuiState,
};
use reprint_reset::maintenance::{
    CleaningGroup, CleaningStrength, DateTimeParts, PrinterState, WaitConfig,
};
use reprint_reset::modeldb::CounterCell;
use reprint_reset::service::DeviceEntry;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
struct FakeIo {
    sent: Vec<Vec<u8>>,
    states: VecDeque<Option<PrinterState>>,
    default_code: u8,
    /// Depois de cada envio, a 1ª leitura mostra trabalhando (0x07) e as
    /// seguintes pronta, como uma impressora que aceitou o comando.
    pending_working: bool,
    /// Simula impressora que ignora o comando (pronta o tempo todo).
    ignore_commands: bool,
    /// Simula sessão de status quebrada após o comando (D4 sem resposta).
    status_unavailable: bool,
}

impl FakeIo {
    fn ready() -> Self {
        Self {
            default_code: 0x04,
            ..Default::default()
        }
    }
    fn ch_params(&self) -> Vec<u8> {
        self.sent
            .iter()
            .filter_map(|packet| {
                packet
                    .windows(2)
                    .position(|w| w == b"CH")
                    .map(|i| packet[i + 5])
            })
            .collect()
    }
    fn has_cmd(&self, cmd: &[u8; 2]) -> bool {
        self.sent
            .iter()
            .any(|packet| packet.windows(2).any(|w| w == cmd))
    }
}

impl PrinterIo for FakeIo {
    fn send_maintenance(
        &mut self,
        data: &[u8],
        _what: &str,
        _log: &dyn Fn(String),
    ) -> Result<(), String> {
        self.sent.push(data.to_vec());
        self.pending_working = !self.ignore_commands;
        Ok(())
    }
    fn read_status(&mut self) -> Option<PrinterState> {
        if self.status_unavailable {
            return None;
        }
        if let Some(state) = self.states.pop_front() {
            return state;
        }
        let code = if self.pending_working {
            self.pending_working = false;
            0x07
        } else {
            self.default_code
        };
        Some(PrinterState {
            code,
            error: None,
            cleaning_info: None,
            raw_fields: String::new(),
        })
    }
}

fn fast_config() -> SequenceConfig {
    let wait = WaitConfig {
        grace: Duration::ZERO,
        poll: Duration::from_millis(1),
        min_cleaning: Duration::ZERO,
        max_wait: Duration::from_secs(5),
    };
    SequenceConfig {
        wait,
        power_wait: wait,
        fallback_cleaning_secs: 0,
        fallback_power_secs: 0,
        fallback_nozzle_secs: 0,
    }
}

struct Harness {
    logs: RefCell<Vec<String>>,
    progress: RefCell<Vec<String>>,
}

impl Harness {
    fn new() -> Self {
        Self {
            logs: RefCell::new(Vec::new()),
            progress: RefCell::new(Vec::new()),
        }
    }
}

fn run_plan(
    io: &mut FakeIo,
    plan: &CleaningPlan,
    confirm_second: bool,
    cancel: &AtomicBool,
) -> Result<SequenceOutcome, String> {
    let harness = Harness::new();
    let log = |m: String| harness.logs.borrow_mut().push(m);
    let progress = |m: String| harness.progress.borrow_mut().push(m);
    let mut confirm = || confirm_second;
    let mut pick = |min: u32, _max: u32| min;
    let now = || DateTimeParts {
        year: 2026,
        month: 12,
        day: 9,
        hour: 13,
        minute: 53,
        second: 0,
    };
    let mut cb = SequenceCallbacks {
        log: &log,
        progress: &progress,
        confirm_second_power: &mut confirm,
        pick_interval: &mut pick,
        now: &now,
    };
    run_cleaning_sequence(io, plan, &fast_config(), cancel, &mut cb)
}

fn plan(strength: CleaningStrength, count: u32) -> CleaningPlan {
    CleaningPlan {
        strength,
        group: CleaningGroup::Todas,
        count,
        min_interval_secs: 0,
        max_interval_secs: 0,
        nozzle_after: false,
    }
}

#[test]
fn estado_guiado_e_botoes() {
    let mut state = GuiState::default();
    assert!(state.headline().0.contains("Procurando"));
    assert!(!state.can_read());
    assert!(!state.can_head());

    state.has_device = true;
    state.model = "L355".to_string();
    assert!(state.headline().0.contains("Pronto para usar"));
    assert!(state.can_read());
    assert!(state.can_head());
    assert!(!state.can_reset(None), "zerar exige leitura antes");

    let dev = DeviceEntry::network(Ipv4Addr::new(192, 168, 0, 25));
    let key = read_key(&dev, "L355");
    state.counters_read = true;
    state.last_read_key = Some(key.clone());
    assert!(state.can_reset(Some(&key)));
    assert!(
        !state.can_reset(Some("outra-impressora")),
        "trocar impressora/modelo bloqueia o zerar"
    );
    assert!(state.headline().0.contains("Contadores lidos"));

    state.busy = true;
    state.busy_what = "Limpando".to_string();
    assert!(!state.can_read() && !state.can_head());
    assert!(state.headline().1.contains("Não desligue"));
}

#[test]
fn textos_em_linguagem_simples() {
    let mut cell = CounterCell::new(0x1C, 0, "waste counter");
    assert_eq!(counter_situation(&cell), "não foi lido");
    cell.current = Some(0);
    assert_eq!(counter_situation(&cell), "já está zerado");
    cell.current = Some(42);
    assert_eq!(counter_situation(&cell), "será zerado");
    assert_eq!(
        translate_desc("waste counter"),
        "Contador de tinta descartada"
    );
    assert!(model_support_text("L355").contains("Suportado"));
    assert!(model_support_text("").contains("Escolha"));
    assert!(model_support_text("ZZZZ999").contains("não está na base"));
    assert!(
        strength_info(CleaningStrength::Forte, CleaningGroup::Coloridas)
            .contains("sem cor isolada")
    );
    let checklist = power_checklist_text("Power cleaning.");
    for item in ["1/3 cheios", "almofada", "damper", "seca por dentro"] {
        assert!(checklist.contains(item), "checklist sem: {item}");
    }
    assert!(parse_ip("192.168.0.25").is_ok());
    assert!(parse_ip("999.1.1.1").is_err());
    assert_eq!(parse_u32_field(" 3 ", "Quantidade").unwrap(), 3);
    assert!(parse_u32_field("três", "Quantidade").is_err());
}

#[test]
fn validacao_trava_power() {
    assert!(validate_cleaning_plan(&plan(CleaningStrength::Fraca, 3)).is_ok());
    assert!(validate_cleaning_plan(&plan(CleaningStrength::Media, 1)).is_ok());
    assert!(validate_cleaning_plan(&plan(CleaningStrength::Forte, 1)).is_ok());
    let blocked = validate_cleaning_plan(&plan(CleaningStrength::Media, 2)).unwrap_err();
    assert!(blocked.contains("Bloqueado por segurança"));
    assert!(validate_cleaning_plan(&plan(CleaningStrength::Forte, 2)).is_err());
    assert!(validate_cleaning_plan(&plan(CleaningStrength::Fraca, 0)).is_err());
    let mut bad_interval = plan(CleaningStrength::Fraca, 2);
    bad_interval.min_interval_secs = 120;
    bad_interval.max_interval_secs = 90;
    assert!(validate_cleaning_plan(&bad_interval).is_err());
}

#[test]
fn teste_de_bicos_envia_je_depois() {
    let mut io = FakeIo::ready();
    let harness = Harness::new();
    let log = |m: String| harness.logs.borrow_mut().push(m);
    let progress = |m: String| harness.progress.borrow_mut().push(m);
    let mut confirm = || true;
    let mut pick = |min: u32, _max: u32| min;
    let now = || DateTimeParts {
        year: 2026,
        month: 12,
        day: 9,
        hour: 0,
        minute: 0,
        second: 0,
    };
    let mut cb = SequenceCallbacks {
        log: &log,
        progress: &progress,
        confirm_second_power: &mut confirm,
        pick_interval: &mut pick,
        now: &now,
    };
    let outcome =
        run_nozzle_check(&mut io, &fast_config(), &AtomicBool::new(false), &mut cb).unwrap();
    assert_eq!(
        outcome,
        SequenceOutcome::Completed {
            cleanings: 0,
            nozzle: true
        }
    );
    assert_eq!(io.sent.len(), 2);
    assert!(io.sent[0].windows(2).any(|w| w == b"NC"));
    assert!(io.sent[1].windows(2).any(|w| w == b"JE"));
}

#[test]
fn automaticas_fraca_com_teste_final() {
    let mut io = FakeIo::ready();
    let mut p = plan(CleaningStrength::Fraca, 3);
    p.group = CleaningGroup::Coloridas;
    p.nozzle_after = true;
    let outcome = run_plan(&mut io, &p, true, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        outcome,
        SequenceOutcome::Completed {
            cleanings: 3,
            nozzle: true
        }
    );
    assert_eq!(io.ch_params(), vec![0x02, 0x02, 0x02]);
    assert!(io.has_cmd(b"NC") && io.has_cmd(b"JE"));
}

#[test]
fn forte_exige_nova_conferencia_antes_da_segunda() {
    let mut io = FakeIo::ready();
    let outcome = run_plan(
        &mut io,
        &plan(CleaningStrength::Forte, 1),
        false,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(outcome, SequenceOutcome::StoppedBeforeSecondPower);
    assert_eq!(
        io.ch_params(),
        vec![0x10],
        "só a primeira power foi enviada"
    );

    let mut io = FakeIo::ready();
    let outcome = run_plan(
        &mut io,
        &plan(CleaningStrength::Forte, 1),
        true,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        outcome,
        SequenceOutcome::Completed {
            cleanings: 1,
            nozzle: false
        }
    );
    assert_eq!(io.ch_params(), vec![0x10, 0x10]);
}

#[test]
fn sequencia_bloqueada_nao_envia_nada() {
    let mut io = FakeIo::ready();
    let result = run_plan(
        &mut io,
        &plan(CleaningStrength::Media, 3),
        true,
        &AtomicBool::new(false),
    );
    assert!(result.is_err());
    assert!(io.sent.is_empty());
}

#[test]
fn power_sem_status_nao_encadeia() {
    let mut io = FakeIo {
        states: VecDeque::from(vec![None, None, None]),
        ..FakeIo::ready()
    };
    let mut p = plan(CleaningStrength::Media, 1);
    p.nozzle_after = true;
    let result = run_plan(&mut io, &p, true, &AtomicBool::new(false));
    assert!(result.unwrap_err().contains("Não confirmei o fim"));
    assert_eq!(
        io.sent.len(),
        1,
        "não enviou o teste com fim não confirmado"
    );
}

#[test]
fn erro_da_impressora_para_sequencia() {
    let mut io = FakeIo {
        states: VecDeque::from(vec![Some(PrinterState {
            code: 0x00,
            error: Some(0x06),
            cleaning_info: None,
            raw_fields: String::new(),
        })]),
        ..FakeIo::ready()
    };
    let result = run_plan(
        &mut io,
        &plan(CleaningStrength::Fraca, 2),
        true,
        &AtomicBool::new(false),
    );
    assert!(result.unwrap_err().contains("sem papel"));
    assert_eq!(io.sent.len(), 1);
}

#[test]
fn parar_no_intervalo() {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_pick = cancel.clone();
    let mut io = FakeIo::ready();
    let harness = Harness::new();
    let log = |m: String| harness.logs.borrow_mut().push(m);
    let progress = |m: String| harness.progress.borrow_mut().push(m);
    let mut confirm = || true;
    let mut pick = move |_min: u32, _max: u32| {
        cancel_pick.store(true, Ordering::Relaxed);
        30
    };
    let now = || DateTimeParts {
        year: 2026,
        month: 12,
        day: 9,
        hour: 0,
        minute: 0,
        second: 0,
    };
    let mut cb = SequenceCallbacks {
        log: &log,
        progress: &progress,
        confirm_second_power: &mut confirm,
        pick_interval: &mut pick,
        now: &now,
    };
    let mut p = plan(CleaningStrength::Fraca, 3);
    p.min_interval_secs = 30;
    p.max_interval_secs = 30;
    let outcome = run_cleaning_sequence(&mut io, &p, &fast_config(), &cancel, &mut cb).unwrap();
    assert_eq!(outcome, SequenceOutcome::Cancelled { cleanings_done: 1 });
    assert_eq!(io.ch_params().len(), 1);
}

#[test]
fn limpeza_ignorada_nao_finge_conclusao() {
    // L355 real: limpeza fraca só das coloridas, impressora parada com luz
    // verde fixa. O app não pode dizer que concluiu nem encadear o teste.
    let mut io = FakeIo {
        ignore_commands: true,
        ..FakeIo::ready()
    };
    let mut p = plan(CleaningStrength::Fraca, 1);
    p.group = CleaningGroup::Coloridas;
    p.nozzle_after = true;
    let result = run_plan(&mut io, &p, true, &AtomicBool::new(false));
    let err = result.unwrap_err();
    assert!(err.contains("não iniciou"), "{err}");
    assert!(err.contains("nada foi executado"), "{err}");
    assert_eq!(io.ch_params(), vec![0x02]);
    assert!(!io.has_cmd(b"NC"), "não encadeou teste de bicos");
}

#[test]
fn teste_de_bicos_pronto_o_tempo_todo_nao_da_erro_falso() {
    // Folha imprime, mas o ST2 fica "pronta" o tempo todo (modelo que não
    // reporta trabalho ou teste rápido demais): conclui com aviso brando
    // no registro e ainda envia o JE, sem erro de "não concluído".
    let mut io = FakeIo {
        ignore_commands: true,
        ..FakeIo::ready()
    };
    let harness = Harness::new();
    let log = |m: String| harness.logs.borrow_mut().push(m);
    let progress = |m: String| harness.progress.borrow_mut().push(m);
    let mut confirm = || true;
    let mut pick = |min: u32, _max: u32| min;
    let now = || DateTimeParts {
        year: 2026,
        month: 12,
        day: 9,
        hour: 0,
        minute: 0,
        second: 0,
    };
    let mut cb = SequenceCallbacks {
        log: &log,
        progress: &progress,
        confirm_second_power: &mut confirm,
        pick_interval: &mut pick,
        now: &now,
    };
    let outcome =
        run_nozzle_check(&mut io, &fast_config(), &AtomicBool::new(false), &mut cb).unwrap();
    assert_eq!(
        outcome,
        SequenceOutcome::Completed {
            cleanings: 0,
            nozzle: true
        }
    );
    assert!(io.has_cmd(b"NC") && io.has_cmd(b"JE"));
    assert!(
        harness
            .logs
            .borrow()
            .iter()
            .any(|m| m.contains("não confirmou a impressão")),
        "aviso brando no registro: {:?}",
        harness.logs.borrow()
    );
}

#[test]
fn status_indisponivel_apos_comando_conclui_sem_erro_falso() {
    // L455 real: limpezas automáticas fraca 3x, comando entregue e a
    // sessão D4 de status quebra ("sem resposta"/"sem crédito"). Deve
    // concluir pelo tempo estimado com aviso, sem erro falso.
    let mut io = FakeIo {
        status_unavailable: true,
        ..FakeIo::ready()
    };
    let mut p = plan(CleaningStrength::Fraca, 3);
    p.nozzle_after = true;
    let outcome = run_plan(&mut io, &p, true, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        outcome,
        SequenceOutcome::Completed {
            cleanings: 3,
            nozzle: true
        }
    );
    assert_eq!(io.ch_params(), vec![0x00, 0x00, 0x00]);
    assert!(io.has_cmd(b"NC") && io.has_cmd(b"JE"));
}

#[test]
fn status_indisponivel_power_nao_encadeia() {
    // Trava mantida: power sem confirmação não envia o próximo ciclo/teste.
    let mut io = FakeIo {
        status_unavailable: true,
        ..FakeIo::ready()
    };
    let mut p = plan(CleaningStrength::Forte, 1);
    p.nozzle_after = true;
    let result = run_plan(&mut io, &p, true, &AtomicBool::new(false));
    assert!(result.unwrap_err().contains("Não confirmei o fim"));
    assert_eq!(io.ch_params(), vec![0x10], "só a primeira power");
    assert!(!io.has_cmd(b"NC"));
}
