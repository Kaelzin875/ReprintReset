// SPDX-License-Identifier: AGPL-3.0-or-later
//! Estado e validação da interface gráfica guiada, sem nada de Windows aqui:
//! esta parte compila e é testada em qualquer sistema (impressora simulada).
//! A janela Win32 (`windows_gui`) só desenha e repassa os cliques.

use crate::maintenance::{
    is_cleaning_sequence_allowed, power_cycles, CleaningGroup, CleaningStrength,
    MAX_POWER_CYCLES_PER_SEQUENCE,
};
use crate::modeldb::{self, CounterCell, ModelSpec};
use crate::service::DeviceEntry;
use std::net::Ipv4Addr;

/// Situação de um contador em linguagem simples (coluna "Situação").
pub fn counter_situation(cell: &CounterCell) -> &'static str {
    match cell.current {
        None => "não foi lido",
        Some(v) if v == cell.reset_value => "já está zerado",
        Some(_) => "será zerado",
    }
}

/// Traduz as descrições da base (em inglês) para a tela.
pub fn translate_desc(desc: &str) -> String {
    match desc.trim().to_ascii_lowercase().as_str() {
        "waste counter" => "Contador de tinta descartada".to_string(),
        "waste counters (?)" => "Contadores auxiliares de descarte".to_string(),
        "waste counter (main pad)" => "Almofada principal".to_string(),
        "waste counter (platen pad)" => "Almofada do platen (impressão sem margem)".to_string(),
        "platen pad counters" => "Contadores da almofada do platen".to_string(),
        _ => desc.to_string(),
    }
}

/// Texto de suporte do modelo escolhido.
pub fn model_support_text(model: &str) -> String {
    if model.trim().is_empty() {
        return "Escolha ou digite o modelo.".to_string();
    }
    match modeldb::find(model) {
        None => "✖ Modelo não está na base.".to_string(),
        Some((spec, _)) if spec.can_write() => "✔ Suportado: leitura e reset.".to_string(),
        Some((spec, _)) if spec.can_read() => {
            "◐ Somente leitura (sem chave de gravação).".to_string()
        }
        Some(_) => "✖ Modelo conhecido, mas sem chave de acesso.".to_string(),
    }
}

/// Chave que amarra uma leitura à impressora+modelo em que ela foi feita.
/// Se qualquer um mudar, o botão "Zerar" volta a ficar bloqueado.
pub fn read_key(device: &DeviceEntry, model: &str) -> String {
    format!(
        "{:?}|{}|{}|{}",
        device.kind,
        device.usb_path.as_deref().unwrap_or(""),
        device.ip.map(|i| i.to_string()).unwrap_or_default(),
        model.trim().to_ascii_uppercase()
    )
}

/// Estado guiado da janela: o que já foi feito e o que pode ser clicado.
#[derive(Debug, Default)]
pub struct GuiState {
    pub busy: bool,
    pub busy_what: String,
    pub has_device: bool,
    pub model: String,
    pub counters_read: bool,
    pub last_read_key: Option<String>,
}

impl GuiState {
    pub fn spec(&self) -> Option<(&'static ModelSpec, String)> {
        modeldb::find(&self.model)
    }

    pub fn model_ok(&self) -> bool {
        self.spec().is_some()
    }

    /// Zerar só depois de ler os contadores desta mesma impressora+modelo.
    pub fn can_reset(&self, current_key: Option<&str>) -> bool {
        !self.busy
            && self.has_device
            && self.counters_read
            && self.spec().map(|(s, _)| s.can_write()).unwrap_or(false)
            && current_key.is_some()
            && self.last_read_key.as_deref() == current_key
    }

    pub fn can_read(&self) -> bool {
        !self.busy && self.has_device && self.spec().map(|(s, _)| s.can_read()).unwrap_or(false)
    }

    pub fn can_restore(&self) -> bool {
        !self.busy && self.has_device && self.spec().map(|(s, _)| s.can_write()).unwrap_or(false)
    }

    /// Cabeça de impressão não depende do modelo estar na base.
    pub fn can_head(&self) -> bool {
        !self.busy && self.has_device
    }

    pub fn steps_text(&self) -> String {
        format!(
            "{} Impressora   {} Modelo   {} Ação",
            if self.has_device { "✔" } else { "1" },
            if self.model_ok() { "✔" } else { "2" },
            if self.counters_read { "✔" } else { "3" },
        )
    }

    /// (título grande, próximo passo) do painel no topo.
    pub fn headline(&self) -> (String, String) {
        if self.busy {
            return (
                format!("{}...", self.busy_what),
                "Aguarde terminar. Não desligue a impressora nem retire o cabo. \
                 Você pode acompanhar os detalhes na aba Registro."
                    .to_string(),
            );
        }
        if !self.has_device {
            return (
                "Procurando a impressora...".to_string(),
                "Ligue a impressora e conecte o cabo USB (ou escolha Rede). \
                 Depois clique em Procurar impressoras."
                    .to_string(),
            );
        }
        if !self.model_ok() {
            return (
                "Confira o modelo".to_string(),
                "Escolha o modelo exato da impressora na lista. Sem o modelo certo, \
                 o programa não lê nem grava nada."
                    .to_string(),
            );
        }
        let name = self
            .spec()
            .map(|(_, n)| n)
            .unwrap_or_else(|| self.model.clone());
        if self.counters_read {
            (
                "Contadores lidos".to_string(),
                "Confira a coluna Situação. Se estiver tudo certo, clique em \
                 2) Zerar contadores. Um backup é salvo antes de gravar."
                    .to_string(),
            )
        } else {
            (
                format!("Pronto para usar: EPSON {name}"),
                "Para as almofadas: clique em 1) Ler contadores. Para a cabeça: \
                 abra a aba Cabeça de impressão e faça o teste de bicos."
                    .to_string(),
            )
        }
    }

    pub fn invalidate_read(&mut self) {
        self.counters_read = false;
        self.last_read_key = None;
    }
}

/// Plano de limpeza validado (avulsa ou automática).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleaningPlan {
    pub strength: CleaningStrength,
    pub group: CleaningGroup,
    pub count: u32,
    pub min_interval_secs: u32,
    pub max_interval_secs: u32,
    pub nozzle_after: bool,
}

impl CleaningPlan {
    pub fn power_cycles(&self) -> u32 {
        power_cycles(self.strength, self.count)
    }
    pub fn needs_power_checklist(&self) -> bool {
        self.strength != CleaningStrength::Fraca
    }
    /// A forte tem 2ª power: exige nova conferência antes dela.
    pub fn needs_second_power_checklist(&self) -> bool {
        self.strength == CleaningStrength::Forte
    }
}

/// Valida quantidade/intervalo e a trava de no máximo 2 power por sequência.
/// Devolve mensagem em linguagem simples quando bloqueia.
pub fn validate_cleaning_plan(plan: &CleaningPlan) -> Result<(), String> {
    if plan.count == 0 || plan.count > 20 {
        return Err("A quantidade de limpezas deve ficar entre 1 e 20.".to_string());
    }
    if plan.min_interval_secs > plan.max_interval_secs {
        return Err("O intervalo mínimo não pode ser maior que o intervalo máximo.".to_string());
    }
    if plan.max_interval_secs > 3600 {
        return Err("O intervalo máximo é de 3600 segundos (1 hora).".to_string());
    }
    // Igual à GUI C# 1.1.2: power cleaning não repete nas automáticas,
    // mesmo quando o total ficaria dentro do teto de 2 por sequência.
    if plan.strength != CleaningStrength::Fraca && plan.count > 1 {
        return Err(format!(
            "Bloqueado por segurança: nas limpezas automáticas, a força {} só pode ter quantidade 1.\n\n\
             Use quantidade 1 na força média/forte, ou escolha a força fraca para repetir várias vezes.",
            plan.strength.name_pt()
        ));
    }
    if !is_cleaning_sequence_allowed(plan.strength, plan.count) {
        return Err(format!(
            "Bloqueado por segurança: {} limpeza(s) na força {} seriam {} power cleanings seguidas.\n\n\
             O limite é {} power cleanings por sequência, para não esvaziar os tanques nem transbordar a almofada.\n\n\
             Use quantidade 1 na força média/forte, ou escolha a força fraca para repetir várias vezes.",
            plan.count,
            plan.strength.name_pt(),
            plan.power_cycles(),
            MAX_POWER_CYCLES_PER_SEQUENCE
        ));
    }
    Ok(())
}

/// Explicação da força/grupo escolhidos (gasto de tinta e limites).
pub fn strength_info(strength: CleaningStrength, group: CleaningGroup) -> String {
    let base = match strength {
        CleaningStrength::Fraca => "Limpeza comum, igual à do driver. Gasta pouca tinta.",
        CleaningStrength::Media => {
            "Power cleaning: bem mais forte. Gasta bastante tinta. Só 1 por sequência."
        }
        CleaningStrength::Forte => {
            "Até duas power cleanings. A segunda só roda após você conferir tanques, almofada e vazamentos."
        }
    };
    if group == CleaningGroup::Todas {
        base.to_string()
    } else {
        format!(
            "{base} Grupo: {} (sem cor isolada; nem todo modelo respeita).",
            group.name_pt()
        )
    }
}

/// Checklist obrigatório antes de qualquer power cleaning.
pub fn power_checklist_text(intro: &str) -> String {
    format!(
        "{intro}\n\nSó continue se você conferiu TODOS estes itens agora:\n\
         • Todos os tanques estão pelo menos 1/3 cheios;\n\
         • A almofada de descarte não está saturada (ou o reservatório externo não está cheio);\n\
         • Nenhuma mangueira ou damper está solto e não há vazamento;\n\
         • A impressora está seca por dentro.\n\n\
         Power cleaning pode esvaziar um tanque e transbordar a almofada. Você conferiu tudo isso?"
    )
}

/// Guia do reset de níveis de tinta pelo painel (não há comando pelo cabo).
pub fn ink_levels_guide_text() -> &'static str {
    "A impressora não tem sensor nos tanques: o nível é um contador estimado pelo uso. \
     Encher os tanques (e os dampers) não muda esse contador.\n\n\
     Com TODOS os tanques cheios até a linha superior:\n\n\
     • Sem tela LCD (ex.: L355/L455): com a luz de tinta acesa, aperte uma vez o botão PARAR (círculo vermelho). A luz apaga e os níveis voltam a 100%.\n\n\
     • Com tela LCD: Manutenção > Abastecer tinta (ou Resetar níveis de tinta), selecione as cores abastecidas e confirme.\n\n\
     Se a luz de tinta e a de papel piscarem alternadas, não é nível de tinta: é o contador das almofadas (use o reset de contadores deste programa)."
}

pub fn parse_ip(text: &str) -> Result<Ipv4Addr, String> {
    text.trim()
        .parse::<Ipv4Addr>()
        .map_err(|_| "Digite um IP válido, por exemplo 192.168.0.25.".to_string())
}

pub fn parse_u32_field(text: &str, what: &str) -> Result<u32, String> {
    text.trim()
        .parse::<u32>()
        .map_err(|_| format!("{what}: digite um número inteiro, por exemplo 3."))
}

pub fn fmt_secs(s: u64) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}
