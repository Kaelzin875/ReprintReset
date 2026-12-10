// SPDX-License-Identifier: AGPL-3.0-or-later
//! Manutenção da cabeça por comandos ESC/P2 "remote mode" e leitura de status ST2.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

// Sai do modo pacote (IEEE 1284.4) caso a impressora tenha ficado nele.
// Bytes idênticos aos da versão C# validada na L355.
const EXIT_PACKET_MODE: &[u8] = b"\0\0\0\x1b\x01@EJL 1284.4\n@EJL     \n";
const INIT: &[u8] = &[0x1B, 0x40]; // ESC @
const REMOTE_OFF: &[u8] = &[0x1B, 0x00, 0x00, 0x00, 0x1B, 0x00];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTimeParts {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Comando remote mode: 2 letras + tamanho (uint16 LE) + argumentos.
pub fn cmd(name: &[u8; 2], args: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + args.len());
    out.extend_from_slice(name);
    out.extend_from_slice(&(args.len() as u16).to_le_bytes());
    out.extend_from_slice(args);
    out
}

fn enter_remote() -> Vec<u8> {
    let mut out = INIT.to_vec();
    out.push(0x1B);
    out.extend(cmd(b"(R", b"\0REMOTE1"));
    out
}

fn set_timer(now: DateTimeParts) -> Vec<u8> {
    cmd(
        b"TI",
        &[
            0x00,
            (now.year >> 8) as u8,
            now.year as u8,
            now.month,
            now.day,
            now.hour,
            now.minute,
            now.second,
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleaningStrength {
    Fraca,
    Media,
    Forte,
}

impl CleaningStrength {
    pub fn name_pt(self) -> &'static str {
        match self {
            Self::Fraca => "fraca (comum)",
            Self::Media => "média (power cleaning)",
            Self::Forte => "forte (power cleaning 2x seguidas)",
        }
    }
    pub fn cycles(self) -> u32 {
        match self {
            Self::Forte => 2,
            _ => 1,
        }
    }
}

/// Grupo de bicos da limpeza (parâmetro do CH): 0x00 todas, 0x01 preto,
/// 0x02 coloridas (ciano+magenta+amarelo). Não há comando conhecido para uma
/// cor isolada (só magenta): o firmware separa no máximo preto x coloridas,
/// e nem todo modelo respeita a seleção.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleaningGroup {
    Todas = 0x00,
    Preto = 0x01,
    Coloridas = 0x02,
}

impl CleaningGroup {
    pub fn name_pt(self) -> &'static str {
        match self {
            Self::Todas => "todas as cores",
            Self::Preto => "só o preto",
            Self::Coloridas => "coloridas (ciano+magenta+amarelo)",
        }
    }
}

/// Trava de segurança após o transbordamento: no máximo 2 power cleanings por sequência.
pub const MAX_POWER_CYCLES_PER_SEQUENCE: u32 = 2;

pub fn power_cycles(strength: CleaningStrength, count: u32) -> u32 {
    match strength {
        CleaningStrength::Fraca => 0,
        CleaningStrength::Media => count,
        CleaningStrength::Forte => count.saturating_mul(2),
    }
}

pub fn is_cleaning_sequence_allowed(strength: CleaningStrength, count: u32) -> bool {
    count >= 1 && power_cycles(strength, count) <= MAX_POWER_CYCLES_PER_SEQUENCE
}

/// Limpeza da cabeça, todas as cores, na força escolhida.
/// Fraca = CH 00 00; Média/Forte = CH 00 10 (power). Forte repete o envio 2x,
/// esperando o fim da primeira; não há terceiro comando universal mais forte.
pub fn build_head_cleaning(now: DateTimeParts, strength: CleaningStrength) -> Vec<u8> {
    build_head_cleaning_group(now, strength, CleaningGroup::Todas)
}

pub fn build_head_cleaning_group(
    now: DateTimeParts,
    strength: CleaningStrength,
    group: CleaningGroup,
) -> Vec<u8> {
    let param = (group as u8)
        | if strength == CleaningStrength::Fraca {
            0x00
        } else {
            0x10
        };
    let mut out = EXIT_PACKET_MODE.to_vec();
    out.extend(enter_remote());
    out.extend(set_timer(now));
    out.extend(cmd(b"CH", &[0x00, param]));
    out.extend_from_slice(REMOTE_OFF);
    out
}

/// Teste de bicos na sequência do escputil: VI + NC alternativo + NC padrão,
/// terminando com FF + ESC NUL + ESC NUL (sem o FF a folha fica dentro, visto na L355).
/// Sem JE no mesmo pacote: ele vai depois, separado, quando o teste termina.
pub fn build_nozzle_check() -> Vec<u8> {
    let mut out = EXIT_PACKET_MODE.to_vec();
    out.extend(enter_remote());
    out.extend(cmd(b"VI", &[0x00, 0x00]));
    out.extend(cmd(b"NC", &[0x00, 0x10]));
    out.extend(cmd(b"NC", &[0x00, 0x00]));
    out.extend_from_slice(REMOTE_OFF);
    out.extend_from_slice(&[0x0C, 0x1B, 0x00, 0x1B, 0x00]);
    out
}

/// Fecha o trabalho de manutenção (JE) depois que ele terminou; ejeta a folha do teste.
pub fn build_job_end() -> Vec<u8> {
    let mut out = EXIT_PACKET_MODE.to_vec();
    out.extend(enter_remote());
    out.extend(cmd(b"JE", &[0x00]));
    out.extend_from_slice(REMOTE_OFF);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrinterState {
    pub code: u8,
    pub error: Option<u8>,
    pub cleaning_info: Option<String>,
    pub raw_fields: String,
}

impl PrinterState {
    pub fn ready(&self) -> bool {
        matches!(self.code, 0x03 | 0x04)
    }
    pub fn working(&self) -> bool {
        matches!(self.code, 0x01 | 0x02 | 0x07 | 0x0F | 0x11)
    }
    pub fn is_error(&self) -> bool {
        self.code == 0x00
    }
    pub fn text(&self) -> String {
        match self.code {
            0x00 => match self.error {
                Some(e) => format!("Erro: {}", error_text(e)),
                None => "Erro".to_string(),
            },
            0x01 => "Imprimindo (autoteste)".to_string(),
            0x02 => "Ocupada".to_string(),
            0x03 => "Aguardando".to_string(),
            0x04 => "Pronta".to_string(),
            0x05 => "Pausada".to_string(),
            0x07 => "Limpando".to_string(),
            0x0A => "Desligando".to_string(),
            0x0F => "Teste de bicos".to_string(),
            0x11 => "Carregando tinta".to_string(),
            other => format!("Estado 0x{other:02X}"),
        }
    }
}

fn error_text(e: u8) -> String {
    match e {
        0x02 => "tampa aberta".to_string(),
        0x04 => "papel atolado".to_string(),
        0x05 => "sem tinta".to_string(),
        0x06 => "sem papel".to_string(),
        0x10 => "almofadas cheias (contador de tinta descartada)".to_string(),
        0x1A => "tampa dos cartuchos aberta".to_string(),
        other => format!("código 0x{other:02X}"),
    }
}

/// Interpreta "@BDC ST2\r\n" + tamanho (uint16 LE) + campos (tipo, tamanho, dados).
/// Entrada truncada/malformada devolve None; nunca entra em pânico.
pub fn parse_status(r: &[u8]) -> Option<PrinterState> {
    const HDR: &[u8] = b"BDC ST2\r\n";
    let start = r
        .windows(HDR.len())
        .position(|w| w == HDR)
        .map(|i| i + HDR.len())?;
    if start + 2 > r.len() {
        return None;
    }
    let declared = u16::from_le_bytes([r[start], r[start + 1]]) as usize;
    let mut pos = start + 2;
    let end = r.len().min(pos.saturating_add(declared));
    let mut state: Option<PrinterState> = None;
    let mut err = None;
    let mut cleaning_info = None;
    let mut raw = String::new();
    while pos + 2 <= end {
        let (typ, len) = (r[pos], r[pos + 1] as usize);
        pos += 2;
        if pos + len > end {
            break;
        }
        if !raw.is_empty() {
            raw.push(' ');
        }
        raw.push_str(&format!("{typ:02X}="));
        for b in &r[pos..pos + len] {
            raw.push_str(&format!("{b:02X}"));
        }
        match typ {
            0x01 if len >= 1 => {
                state = Some(PrinterState {
                    code: r[pos],
                    error: None,
                    cleaning_info: None,
                    raw_fields: String::new(),
                })
            }
            0x02 if len >= 1 => err = Some(r[pos]),
            0x0C => {
                cleaning_info = Some(
                    r[pos..pos + len]
                        .iter()
                        .map(|b| format!("{b:02X}"))
                        .collect(),
                )
            }
            _ => {}
        }
        pos += len;
    }
    state.map(|mut st| {
        st.error = err;
        st.cleaning_info = cleaning_info;
        st.raw_fields = raw;
        st
    })
}

/// Tipo de manutenção aguardada. A distinção importa quando o status nunca
/// sai de "pronta": numa limpeza isso é comando ignorado (erro), mas no
/// teste de bicos alguns modelos imprimem a folha sem reportar estado de
/// trabalho no ST2 (ou terminam antes da 1ª consulta), então tratar como
/// erro gera falso "não concluído" com a folha já impressa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitKind {
    Cleaning,
    NozzleCheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Finished,
    /// Pronta o tempo todo no teste de bicos, após o tempo mínimo: a folha
    /// pode ter impresso sem o ST2 mostrar trabalho. Concluir com aviso
    /// brando para conferir a folha, sem fingir confirmação pelo status.
    FinishedUnconfirmed,
    /// A impressora ficou pronta o tempo todo: o comando foi ignorado
    /// (visto na L355 com limpeza só das coloridas) e nada foi executado.
    NotStarted,
    Unknown,
    Error,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, Copy)]
pub struct WaitConfig {
    pub grace: Duration,
    pub poll: Duration,
    pub min_cleaning: Duration,
    pub max_wait: Duration,
}

impl Default for WaitConfig {
    fn default() -> Self {
        Self {
            grace: Duration::from_secs(4),
            poll: Duration::from_secs(3),
            min_cleaning: Duration::from_secs(20),
            max_wait: Duration::from_secs(360),
        }
    }
}

fn sleep_interruptible(d: Duration, cancel: &AtomicBool) -> bool {
    let start = Instant::now();
    while start.elapsed() < d {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let remaining = d - start.elapsed();
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
    !cancel.load(Ordering::Relaxed)
}

/// Espera a manutenção terminar consultando o status: duas leituras "pronta" seguidas,
/// depois de ver a impressora trabalhando (ou após o tempo mínimo).
pub fn wait_until_finished<F, P, L>(
    mut read_state: F,
    config: WaitConfig,
    kind: WaitKind,
    cancel: &AtomicBool,
    mut progress: P,
    mut log: L,
) -> (WaitOutcome, Option<PrinterState>, Duration)
where
    F: FnMut() -> Option<PrinterState>,
    P: FnMut(&PrinterState, Duration),
    L: FnMut(String),
{
    let start = Instant::now();
    if !sleep_interruptible(config.grace, cancel) {
        return (WaitOutcome::Cancelled, None, start.elapsed());
    }
    let mut saw_working = false;
    let mut ready_streak = 0u32;
    let mut failures = 0u32;
    let mut last: Option<PrinterState> = None;
    let mut last_logged = String::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return (WaitOutcome::Cancelled, last, start.elapsed());
        }
        match read_state() {
            None => {
                failures += 1;
                if failures >= 3 {
                    return (WaitOutcome::Unknown, last, start.elapsed());
                }
            }
            Some(st) => {
                failures = 0;
                progress(&st, start.elapsed());
                let line = format!(
                    "status 0x{:02X} ({}){}{}",
                    st.code,
                    st.text(),
                    st.cleaning_info
                        .as_ref()
                        .map(|c| format!(" limpeza-info={c}"))
                        .unwrap_or_default(),
                    if st.raw_fields.is_empty() {
                        String::new()
                    } else {
                        format!(" campos=[{}]", st.raw_fields)
                    }
                );
                if line != last_logged {
                    log(format!("  [{}s] {line}", start.elapsed().as_secs()));
                    last_logged = line;
                }
                if st.is_error() {
                    return (WaitOutcome::Error, Some(st), start.elapsed());
                }
                if st.working() {
                    saw_working = true;
                    ready_streak = 0;
                } else if st.ready() {
                    ready_streak += 1;
                    if ready_streak >= 2 && saw_working {
                        return (WaitOutcome::Finished, Some(st), start.elapsed());
                    }
                    // Pronta desde o início até passar o tempo mínimo.
                    // Limpeza: o comando não pegou; não fingir que concluiu.
                    // Teste de bicos: a folha pode ter impresso sem o ST2
                    // mostrar trabalho; concluir sem confirmação (aviso
                    // brando), em vez de erro falso com a folha na mão.
                    if ready_streak >= 2 && start.elapsed() >= config.min_cleaning {
                        let outcome = match kind {
                            WaitKind::Cleaning => WaitOutcome::NotStarted,
                            WaitKind::NozzleCheck => WaitOutcome::FinishedUnconfirmed,
                        };
                        return (outcome, Some(st), start.elapsed());
                    }
                } else {
                    // Estado intermediário/desconhecido quebra a sequência
                    // de "pronta": exige duas leituras prontas seguidas.
                    ready_streak = 0;
                }
                last = Some(st);
            }
        }
        if start.elapsed() > config.max_wait {
            return (WaitOutcome::Timeout, last, start.elapsed());
        }
        if !sleep_interruptible(config.poll, cancel) {
            return (WaitOutcome::Cancelled, last, start.elapsed());
        }
    }
}
