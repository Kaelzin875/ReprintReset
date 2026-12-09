// SPDX-License-Identifier: AGPL-3.0-or-later
//! Base de modelos Epson (gerada do projeto reinkpy).

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy)]
pub struct MemEntry {
    pub desc: &'static str,
    pub addr: &'static [u32],
    pub reset: &'static [u32],
}

impl MemEntry {
    /// Contadores que entram no reset: almofadas de resíduo e do platen.
    pub fn is_resettable(&self) -> bool {
        let d = self.desc.to_ascii_lowercase();
        d.contains("waste counter") || d.contains("platen pad")
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ModelSpec {
    pub rkey: Option<u16>,
    pub wkey: Option<&'static [u8]>,
    pub rlen: usize,
    pub wlen: usize,
    pub models: &'static [&'static str],
    pub mem: &'static [MemEntry],
}

impl ModelSpec {
    pub fn can_read(&self) -> bool {
        self.rkey.is_some()
    }
    pub fn can_write(&self) -> bool {
        self.can_read() && self.wkey.map(|k| k.len()) == Some(8)
    }
    pub fn wkey_bytes(&self) -> Option<[u8; 8]> {
        let k = self.wkey?;
        if k.len() != 8 {
            return None;
        }
        let mut out = [0u8; 8];
        out.copy_from_slice(k);
        Some(out)
    }

    /// Plano de reset: cada endereço uma vez; se repetir, vale o último (igual ao reinkpy).
    pub fn reset_plan(&self) -> Vec<CounterCell> {
        let mut order: Vec<u32> = Vec::new();
        let mut map: HashMap<u32, CounterCell> = HashMap::new();
        for m in self.mem.iter().filter(|m| m.is_resettable()) {
            for (i, &addr) in m.addr.iter().enumerate() {
                if !map.contains_key(&addr) {
                    order.push(addr);
                }
                map.insert(
                    addr,
                    CounterCell {
                        addr,
                        reset_value: m.reset.get(i).copied().unwrap_or(0) as u8,
                        desc: m.desc.to_string(),
                        current: None,
                    },
                );
            }
        }
        order.into_iter().filter_map(|a| map.remove(&a)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterCell {
    pub addr: u32,
    pub reset_value: u8,
    pub desc: String,
    pub current: Option<u8>,
}

impl CounterCell {
    pub fn new(addr: u32, reset_value: u8, desc: impl Into<String>) -> Self {
        Self {
            addr,
            reset_value,
            desc: desc.into(),
            current: None,
        }
    }
}

/// Normaliza "EPSON L3250 Series" -> "L3250".
pub fn normalize(name: &str) -> String {
    let mut n = name.trim().to_string();
    if n.get(..6)
        .map(|p| p.eq_ignore_ascii_case("EPSON "))
        .unwrap_or(false)
    {
        n = n[6..].trim_start().to_string();
    }
    if n.len() >= 7
        && n.get(n.len() - 7..)
            .map(|p| p.eq_ignore_ascii_case(" Series"))
            .unwrap_or(false)
    {
        n.truncate(n.len() - 7);
    }
    n.trim().to_string()
}

fn key(name: &str) -> String {
    normalize(name)
        .chars()
        .map(|c| {
            if c.is_whitespace() || c == '_' {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .to_uppercase()
}

fn by_name() -> &'static HashMap<String, &'static ModelSpec> {
    static MAP: std::sync::OnceLock<HashMap<String, &'static ModelSpec>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let mut d = HashMap::new();
        for spec in crate::modeldb_generated::SPECS {
            for model in spec.models {
                d.entry(key(model)).or_insert(spec);
            }
        }
        d
    })
}

fn loose_by_name() -> &'static HashMap<String, (String, &'static ModelSpec)> {
    static MAP: std::sync::OnceLock<HashMap<String, (String, &'static ModelSpec)>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let mut d = HashMap::new();
        for (candidate, spec) in by_name() {
            let loose: String = candidate
                .chars()
                .filter(|c| *c != ' ' && *c != '-')
                .collect();
            d.entry(loose).or_insert_with(|| (candidate.clone(), *spec));
        }
        d
    })
}

pub fn find(name: &str) -> Option<(&'static ModelSpec, String)> {
    let k = key(name);
    if k.is_empty() {
        return None;
    }
    let map = by_name();
    if let Some(spec) = map.get(&k) {
        return Some((*spec, normalize(name)));
    }
    // Tolera diferenças de espaço/hífen ("ET 2720" x "ET-2720").
    let loose: String = k.chars().filter(|c| *c != ' ' && *c != '-').collect();
    loose_by_name()
        .get(&loose)
        .map(|(candidate, spec)| (*spec, candidate.clone()))
}

pub fn all_model_names() -> Vec<&'static str> {
    let mut seen = HashSet::new();
    let mut names: Vec<&'static str> = Vec::new();
    for spec in crate::modeldb_generated::SPECS {
        for model in spec.models {
            if seen.insert(model.to_ascii_uppercase()) {
                names.push(model);
            }
        }
    }
    names.sort_by_key(|a| a.to_ascii_uppercase());
    names
}

pub fn count() -> usize {
    by_name().len()
}

/// Como na versão C#: conta por modelo conhecido, não por grupo de especificação.
pub fn writable_count() -> usize {
    by_name().values().filter(|s| s.can_write()).count()
}
