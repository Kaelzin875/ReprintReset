// SPDX-License-Identifier: AGPL-3.0-or-later
//! Operações usadas pela GUI (e testáveis com impressora simulada):
//! teste de bicos e sequência de limpezas com as travas de segurança.
//! Nenhum comando novo de impressora é inventado aqui: só os bytes já
//! validados de `maintenance` (CH/NC/JE) e a espera por status ST2.

use crate::gui_state::{fmt_secs, validate_cleaning_plan, CleaningPlan};
use crate::maintenance::{
    build_head_cleaning_group, build_job_end, build_nozzle_check, wait_until_finished,
    CleaningStrength, DateTimeParts, PrinterState, WaitConfig, WaitKind, WaitOutcome,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Transporte da impressora para manutenção. A implementação Windows usa
/// USB direto ou rede (RAW/LPR) e reaproveita uma única sessão de status
/// durante cada espera (abrir/fechar D4 a cada consulta era o defeito original).
pub trait PrinterIo {
    fn send_maintenance(
        &mut self,
        data: &[u8],
        what: &str,
        log: &dyn Fn(String),
    ) -> Result<(), String>;
    fn read_status(&mut self) -> Option<PrinterState>;
    /// Chamado antes de cada espera: a próxima leitura abre sessão nova.
    fn reset_status_session(&mut self) {}
}

#[derive(Debug, Clone, Copy)]
pub struct SequenceConfig {
    pub wait: WaitConfig,
    pub power_wait: WaitConfig,
    pub fallback_cleaning_secs: u64,
    pub fallback_power_secs: u64,
    pub fallback_nozzle_secs: u64,
}

impl Default for SequenceConfig {
    fn default() -> Self {
        Self {
            wait: WaitConfig::default(),
            power_wait: WaitConfig {
                max_wait: Duration::from_secs(15 * 60),
                ..WaitConfig::default()
            },
            fallback_cleaning_secs: 120,
            fallback_power_secs: 420,
            fallback_nozzle_secs: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SequenceOutcome {
    Completed {
        cleanings: u32,
        nozzle: bool,
    },
    /// Usuário não confirmou a conferência antes da 2ª power da forte.
    StoppedBeforeSecondPower,
    Cancelled {
        cleanings_done: u32,
    },
}

pub struct SequenceCallbacks<'a> {
    pub log: &'a dyn Fn(String),
    pub progress: &'a dyn Fn(String),
    /// Nova conferência obrigatória antes da segunda power cleaning.
    pub confirm_second_power: &'a mut dyn FnMut() -> bool,
    /// Intervalo (segundos) entre limpezas, dentro de [min, max].
    pub pick_interval: &'a mut dyn FnMut(u32, u32) -> u32,
    pub now: &'a dyn Fn() -> DateTimeParts,
}

#[allow(clippy::too_many_arguments)]
fn wait_for(
    io: &mut dyn PrinterIo,
    what: &str,
    kind: WaitKind,
    power: bool,
    fallback_secs: u64,
    config: &SequenceConfig,
    cancel: &AtomicBool,
    cb: &SequenceCallbacks,
) -> Result<WaitOutcome, String> {
    (cb.progress)(format!("{what} em andamento..."));
    io.reset_status_session();
    let wait_config = if power {
        config.power_wait
    } else {
        config.wait
    };
    let (outcome, last, elapsed) = wait_until_finished(
        || {
            let state = io.read_status();
            if state.is_none() {
                // Sessão de status quebrada (ex.: D4 após o comando de
                // manutenção): descartar para a próxima consulta reabrir,
                // em vez de repetir o erro na mesma sessão morta.
                io.reset_status_session();
            }
            state
        },
        wait_config,
        kind,
        cancel,
        |st, t| {
            (cb.progress)(format!(
                "{what} em andamento — impressora: {} ({})",
                st.text(),
                fmt_secs(t.as_secs())
            ))
        },
        |m| (cb.log)(m),
    );
    match outcome {
        WaitOutcome::Finished => {
            (cb.log)(format!(
                "{what} terminou (levou {}).",
                fmt_secs(elapsed.as_secs())
            ));
            Ok(outcome)
        }
        WaitOutcome::FinishedUnconfirmed => {
            (cb.log)(format!(
                "{what}: a impressora ficou pronta o tempo todo e o status não confirmou a impressão.                  Confira a folha; se ela não saiu, verifique papel/tampa e tente de novo."
            ));
            Ok(outcome)
        }
        WaitOutcome::NotStarted => Err(format!(
            "A impressora não iniciou \"{what}\": ela ficou pronta o tempo todo, então o comando foi ignorado e nada foi executado. \
             Isso pode acontecer com limpeza seletiva (preto/coloridas) em modelo que não respeita o grupo. \
             Confira o Registro e, se for testar de novo, use Todas as cores na sua impressora de bancada."
        )),
        WaitOutcome::Error => Err(format!(
            "A impressora informou: {}. O processo foi interrompido.",
            last.map(|s| s.text()).unwrap_or_default()
        )),
        WaitOutcome::Unknown => {
            // Comando já entregue, mas o status ficou indisponível (visto
            // na L455: sessão D4 quebra após a manutenção). Aguardar o
            // tempo estimado tentando reabrir o status espaçado; se voltar
            // pronta, confirma. Sem voltar, conclui sem falso erro — exceto
            // power cleaning, que segue sem confirmação para a trava não
            // encadear o próximo ciclo.
            let rest = fallback_secs.saturating_sub(elapsed.as_secs());
            (cb.log)(format!(
                "Status indisponível após o comando entregue. Vou aguardar {} (tempo estimado), tentando reabrir o status, sem confirmar o fim por ele.",
                fmt_secs(rest)
            ));
            let deadline = Instant::now() + Duration::from_secs(rest);
            let mut next_attempt = Instant::now() + Duration::from_secs(15);
            let mut last_seen: Option<PrinterState> = None;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(WaitOutcome::Cancelled);
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                if now >= next_attempt {
                    io.reset_status_session();
                    if let Some(st) = io.read_status() {
                        if st.is_error() {
                            return Err(format!(
                                "A impressora informou: {}. O processo foi interrompido.",
                                st.text()
                            ));
                        }
                        if st.ready() {
                            (cb.log)(format!(
                                "{what} terminou (status voltou: {}).",
                                st.text()
                            ));
                            return Ok(WaitOutcome::Finished);
                        }
                        last_seen = Some(st);
                    } else {
                        io.reset_status_session();
                    }
                    next_attempt = Instant::now() + Duration::from_secs(15);
                }
                let left = deadline.saturating_duration_since(now).as_secs();
                (cb.progress)(format!(
                    "{what} em andamento (estimado) — termina em {}",
                    fmt_secs(left)
                ));
                std::thread::sleep(Duration::from_millis(100));
            }
            if let Some(st) = last_seen {
                if st.working() {
                    (cb.log)(format!(
                        "Aviso: a impressora continua ocupada ({}) após o tempo estimado.",
                        st.text()
                    ));
                    return Ok(WaitOutcome::Timeout);
                }
            }
            if power {
                (cb.log)(
                    "Fim da power cleaning não confirmado pelo status.".to_string(),
                );
                Ok(WaitOutcome::Unknown)
            } else {
                (cb.log)(format!(
                    "{what} concluído pelo tempo estimado, sem confirmação do status. Confira a impressora/folha."
                ));
                Ok(WaitOutcome::FinishedUnconfirmed)
            }
        }
        WaitOutcome::Timeout => {
            (cb.log)(format!(
                "Aviso: a impressora continua ocupada depois de {} ({}).",
                fmt_secs(elapsed.as_secs()),
                last.map(|s| s.text()).unwrap_or_default()
            ));
            Ok(outcome)
        }
        WaitOutcome::Cancelled => Ok(outcome),
    }
}

fn countdown(
    seconds: u64,
    cancel: &AtomicBool,
    text: impl Fn(u64) -> String,
    progress: &dyn Fn(String),
) -> bool {
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let elapsed = start.elapsed().as_secs_f64();
        let remaining = seconds as f64 - elapsed;
        if remaining <= 0.0 {
            return true;
        }
        progress(text(remaining.ceil() as u64));
        std::thread::sleep(Duration::from_millis(100).min(Duration::from_secs_f64(remaining)));
    }
}

/// Teste de bicos completo: envia, acompanha até terminar e só então manda o JE
/// separado (sem isso a folha fica parada dentro, visto na L355).
pub fn run_nozzle_check(
    io: &mut dyn PrinterIo,
    config: &SequenceConfig,
    cancel: &AtomicBool,
    cb: &mut SequenceCallbacks,
) -> Result<SequenceOutcome, String> {
    (cb.progress)("Teste de bicos: enviando...".to_string());
    io.send_maintenance(&build_nozzle_check(), "teste de bicos", cb.log)?;
    (cb.log)("Teste de bicos enviado. Acompanhando a impressora até ela terminar...".to_string());
    let outcome = wait_for(
        io,
        "Teste de bicos",
        WaitKind::NozzleCheck,
        false,
        config.fallback_nozzle_secs,
        config,
        cancel,
        cb,
    )?;
    if outcome == WaitOutcome::Cancelled {
        (cb.progress)("Teste de bicos interrompido pelo usuário.".to_string());
        return Ok(SequenceOutcome::Cancelled { cleanings_done: 0 });
    }
    io.send_maintenance(&build_job_end(), "fim do trabalho (JE)", cb.log)?;
    (cb.progress)("Teste de bicos concluído.".to_string());
    (cb.log)(
        "Confira a folha: linhas falhadas indicam bicos entupidos; nesse caso, faça uma limpeza."
            .to_string(),
    );
    Ok(SequenceOutcome::Completed {
        cleanings: 0,
        nozzle: true,
    })
}

/// Limpeza avulsa (count=1) ou automática, com intervalo contado a partir do
/// fim de cada limpeza e teste de bicos opcional no final.
pub fn run_cleaning_sequence(
    io: &mut dyn PrinterIo,
    plan: &CleaningPlan,
    config: &SequenceConfig,
    cancel: &AtomicBool,
    cb: &mut SequenceCallbacks,
) -> Result<SequenceOutcome, String> {
    validate_cleaning_plan(plan)?;
    let cycles = plan.strength.cycles();
    let power = plan.strength != CleaningStrength::Fraca;
    let mut done = 0u32;
    for i in 1..=plan.count {
        if cancel.load(Ordering::Relaxed) {
            (cb.progress)(format!(
                "Interrompido pelo usuário após {done} limpeza(s) concluída(s)."
            ));
            return Ok(SequenceOutcome::Cancelled {
                cleanings_done: done,
            });
        }
        let what = if plan.count == 1 {
            "Limpeza".to_string()
        } else {
            format!("Limpeza {i} de {}", plan.count)
        };
        for c in 1..=cycles {
            if c == 2 {
                (cb.progress)(
                    "Primeira power cleaning concluída. Confira a impressora antes da segunda."
                        .to_string(),
                );
                if !(cb.confirm_second_power)() {
                    (cb.log)(
                        "Segunda power cleaning cancelada pelo usuário após a conferência. Sequência parada."
                            .to_string(),
                    );
                    (cb.progress)(
                        "Parado após a primeira power cleaning. Confira a impressora e o teste de bicos."
                            .to_string(),
                    );
                    return Ok(SequenceOutcome::StoppedBeforeSecondPower);
                }
            }
            let cycle = if cycles == 1 {
                what.clone()
            } else {
                format!("{what} (power {c} de {cycles})")
            };
            (cb.progress)(format!("{cycle}: enviando..."));
            io.send_maintenance(
                &build_head_cleaning_group((cb.now)(), plan.strength, plan.group),
                &format!(
                    "limpeza da cabeça ({}, {})",
                    plan.strength.name_pt(),
                    plan.group.name_pt()
                ),
                cb.log,
            )?;
            (cb.log)(format!(
                "{cycle} enviada. Acompanhando a impressora até ela terminar..."
            ));
            let outcome = wait_for(
                io,
                &cycle,
                WaitKind::Cleaning,
                power,
                if power {
                    config.fallback_power_secs
                } else {
                    config.fallback_cleaning_secs
                },
                config,
                cancel,
                cb,
            )?;
            if outcome == WaitOutcome::Cancelled {
                (cb.progress)(format!(
                    "Interrompido pelo usuário após {done} limpeza(s) concluída(s)."
                ));
                return Ok(SequenceOutcome::Cancelled {
                    cleanings_done: done,
                });
            }
            let has_next = c < cycles || i < plan.count || plan.nozzle_after;
            // Nunca enviar o próximo comando com a impressora ainda ocupada, nem
            // encadear power cleaning sem confirmar que a anterior terminou.
            if has_next
                && (outcome == WaitOutcome::Timeout || (power && outcome == WaitOutcome::Unknown))
            {
                return Err(format!(
                    "Não confirmei o fim de \"{cycle}\", então parei aqui para não enviar outro comando com a impressora possivelmente ocupada. \
                     Espere ela ficar pronta e confira o teste de bicos antes de repetir."
                ));
            }
        }
        done = i;
        if i == plan.count {
            break;
        }
        let wait = (cb.pick_interval)(plan.min_interval_secs, plan.max_interval_secs);
        (cb.log)(format!(
            "Aguardando {} até a limpeza {}.",
            fmt_secs(wait as u64),
            i + 1
        ));
        if !countdown(
            wait as u64,
            cancel,
            |left| format!("{what} concluída. Próxima limpeza em {}", fmt_secs(left)),
            cb.progress,
        ) {
            (cb.progress)(format!(
                "Interrompido pelo usuário após {done} limpeza(s) concluída(s)."
            ));
            return Ok(SequenceOutcome::Cancelled {
                cleanings_done: done,
            });
        }
    }
    if plan.nozzle_after {
        if let SequenceOutcome::Cancelled { .. } = run_nozzle_check(io, config, cancel, cb)? {
            return Ok(SequenceOutcome::Cancelled {
                cleanings_done: done,
            });
        }
    }
    let text = if plan.count == 1 && !plan.nozzle_after {
        "Limpeza concluída.".to_string()
    } else {
        format!(
            "Concluído: {done} limpeza(s){}.",
            if plan.nozzle_after {
                " e teste de bicos"
            } else {
                ""
            }
        )
    };
    (cb.progress)(text.clone());
    (cb.log)(text);
    Ok(SequenceOutcome::Completed {
        cleanings: done,
        nozzle: plan.nozzle_after,
    })
}

/// Intervalo aleatório em [min, max] sem dependências (xorshift do relógio).
pub fn random_interval(min: u32, max: u32) -> u32 {
    if max <= min {
        return min;
    }
    let mut x = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        | 1;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    min + (x % (max - min + 1) as u64) as u32
}

/// Pasta de backups/registro: Documentos\Reprint Reset (ou $REPRINT_DATA_DIR).
pub fn data_folder() -> PathBuf {
    if let Ok(dir) = std::env::var("REPRINT_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("Documents").join("Reprint Reset")
}

/// Acrescenta uma linha ao registro.log (falha de disco não derruba o programa).
/// Teto do registro.log antes de rotacionar para registro.log.old.
pub const LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

pub fn append_log_file(folder: &std::path::Path, line: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(folder);
    let path = folder.join("registro.log");
    // Rotação simples: arquivo grande demais vira .old (substituindo o
    // anterior) para o registro não crescer sem limite com o app aberto.
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > LOG_MAX_BYTES {
        let _ = std::fs::rename(&path, folder.join("registro.log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Data/hora local no Windows (GetLocalTime, sem dependências); fora dele,
/// UTC como reserva de desenvolvimento. Vale para log, backups e comando TI.
pub fn now_parts() -> DateTimeParts {
    #[cfg(windows)]
    {
        if let Some(parts) = windows_local_now() {
            return parts;
        }
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    DateTimeParts {
        year: year as u16,
        month: month as u8,
        day: day as u8,
        hour: (tod / 3600) as u8,
        minute: ((tod % 3600) / 60) as u8,
        second: (tod % 60) as u8,
    }
}

pub fn timestamp() -> String {
    let p = now_parts();
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        p.year, p.month, p.day, p.hour, p.minute, p.second
    )
}

pub fn clock_hms() -> String {
    let p = now_parts();
    format!("{:02}:{:02}:{:02}", p.hour, p.minute, p.second)
}

/// Algoritmo civil de Howard Hinnant: dias desde 1970-01-01 -> (ano, mês, dia).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(windows)]
fn windows_local_now() -> Option<DateTimeParts> {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeW {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(time: *mut SystemTimeW);
    }
    let mut t = SystemTimeW::default();
    unsafe { GetLocalTime(&mut t) };
    if t.year == 0 || !(1..=12).contains(&t.month) || !(1..=31).contains(&t.day) {
        return None;
    }
    Some(DateTimeParts {
        year: t.year,
        month: t.month as u8,
        day: t.day as u8,
        hour: t.hour as u8,
        minute: t.minute as u8,
        second: t.second as u8,
    })
}
