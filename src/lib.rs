// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reprint Reset em Rust: reset das almofadas e manutenção da cabeça Epson.
//!
//! Port da versão C# 1.1.1: base de modelos do reinkpy, EPSON-CTRL por
//! USB/D4 (Windows) ou SNMP, manutenção remote mode (CH/NC) por USB ou rede
//! (RAW 9100 / LPR 515). O núcleo usa só a biblioteca padrão; a interface
//! gráfica padrão no Windows é egui/eframe (`egui_gui`, dependência só
//! Windows), com a antiga Win32 mantida como alternativa.

// chunks_exact (não as_chunks) para compilar na toolchain 1.77.2 do Win7.
#![allow(clippy::chunks_exact_to_as_chunks)]

pub mod app_ops;
pub mod d4;
pub mod discovery;
#[cfg(all(windows, feature = "egui-gui"))]
pub mod egui_gui;
pub mod epson;
#[cfg(windows)]
pub mod gui_backend;
pub mod gui_state;
#[cfg(windows)]
mod logo_data;
pub mod maintenance;
pub mod modeldb;
mod modeldb_generated;
pub mod netmaint;
pub mod notify;
pub mod os_store;
pub mod service;
pub mod snmp;
pub mod startup;
pub mod supabase;
pub mod update;
#[cfg(windows)]
pub mod windows_discovery;
#[cfg(windows)]
pub mod windows_gui;
#[cfg(windows)]
pub mod windows_http;
#[cfg(windows)]
pub mod windows_usb;
