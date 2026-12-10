// SPDX-License-Identifier: AGPL-3.0-or-later
//! Testes do port em Rust: impressora simulada (D4 + EEPROM), bytes de manutenção,
//! status, SNMP, rede local e entradas malformadas (fuzz determinístico).

use reprint_reset::d4::{D4CtrlChannel, RawDevice};
use reprint_reset::epson::{parse_eeprom_reply, parse_ieee1284, EpsonPrinter};
use reprint_reset::maintenance::{
    build_head_cleaning, build_head_cleaning_group, build_job_end, build_nozzle_check,
    is_cleaning_sequence_allowed, parse_status, power_cycles, wait_until_finished, CleaningGroup,
    CleaningStrength, DateTimeParts, WaitConfig, WaitKind, WaitOutcome,
};
use reprint_reset::modeldb;
use reprint_reset::service::{self, DeviceEntry};
use reprint_reset::snmp;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

// ---------------------------------------------------------------- impressora simulada

#[derive(Default)]
struct FakeState {
    eeprom: HashMap<u32, u8>,
    violations: Vec<String>,
    rkey: u16,
    wkey: Vec<u8>,
    revision: u8,
    reject_writes: bool,
    in_d4: bool,
    writes: usize,
    out: VecDeque<u8>,
    input: Vec<u8>,
    host_credit_for_me: i32,
    my_credit_to_host: HashMap<u16, i32>,
    negotiated: i32,
    rnd: u64,
}

impl FakeState {
    fn new(revision: u8) -> Self {
        Self {
            rkey: 0x364A,
            wkey: b"Nbsjcbzb".to_vec(),
            revision,
            negotiated: -1,
            rnd: 42,
            ..Default::default()
        }
    }
    fn next_rnd(&mut self) -> usize {
        self.rnd = self.rnd.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((self.rnd >> 33) % 8 + 1) as usize
    }
    fn on_packet(&mut self, psid: u8, ssid: u8, credit: u8, p: &[u8]) {
        let cid = ((psid as u16) << 8) | ssid as u16;
        self.host_credit_for_me += credit as i32;
        let is_init = cid == 0 && p.first() == Some(&0x00);
        let is_credit = cid == 0 && matches!(p.first(), Some(0x03) | Some(0x04));
        if !is_init && !is_credit {
            let have = self.my_credit_to_host.get(&cid).copied().unwrap_or(0);
            if have <= 0 {
                self.violations.push(format!(
                    "host enviou sem crédito no canal {cid:04X} (cmd {:02X})",
                    p.first().copied().unwrap_or(0)
                ));
            }
            self.my_credit_to_host.insert(cid, have - 1);
        }
        if cid == 0 {
            self.on_tx(p);
        } else {
            self.on_data(psid, ssid, p);
        }
    }
    fn reply(&mut self, psid: u8, ssid: u8, payload: &[u8], grant: u8) {
        if self.host_credit_for_me <= 0 {
            self.violations
                .push("impressora sem crédito para responder".into());
        }
        self.host_credit_for_me -= 1;
        let cid = ((psid as u16) << 8) | ssid as u16;
        if grant > 0 {
            *self.my_credit_to_host.entry(cid).or_insert(0) += grant as i32;
        }
        let len = 6 + payload.len();
        for b in [psid, ssid, (len >> 8) as u8, len as u8, grant, 0]
            .iter()
            .chain(payload.iter())
        {
            self.out.push_back(*b);
        }
    }
    fn on_tx(&mut self, p: &[u8]) {
        match p[0] {
            0x00 => {
                if p[1] != self.revision {
                    let rev = self.revision;
                    self.reply(0, 0, &[0x80, 0x02, rev], 1);
                    return;
                }
                self.negotiated = self.revision as i32;
                let rev = self.revision;
                self.reply(0, 0, &[0x80, 0x00, rev], 1);
            }
            0x01 => {
                let expected = if self.negotiated == 0x10 { 11 } else { 9 };
                if p.len() != expected {
                    self.violations.push(format!(
                        "OpenChannel com {} bytes (esperado {expected})",
                        p.len()
                    ));
                }
                let (a, b) = (p[1], p[2]);
                self.reply(0, 0, &[0x81, 0x00, a, b, 0, 0x40, 0, 0x40, 0, 0, 0, 0], 1);
            }
            0x04 => {
                let expected = if self.negotiated == 0x10 { 7 } else { 5 };
                if p.len() != expected {
                    self.violations.push(format!(
                        "CreditRequest com {} bytes (esperado {expected})",
                        p.len()
                    ));
                }
                let cid = ((p[1] as u16) << 8) | p[2] as u16;
                *self.my_credit_to_host.entry(cid).or_insert(0) += 2;
                let (a, b) = (p[1], p[2]);
                self.reply(0, 0, &[0x84, 0x00, a, b, 0x00, 0x02], 1);
            }
            0x02 => {
                let (a, b) = (p[1], p[2]);
                self.reply(0, 0, &[0x82, 0x00, a, b], 1);
            }
            0x08 => {
                self.reply(0, 0, &[0x88, 0x00], 1);
                self.in_d4 = false;
            }
            other => self
                .violations
                .push(format!("comando de transação desconhecido {other:02X}")),
        }
    }
    fn on_data(&mut self, psid: u8, ssid: u8, p: &[u8]) {
        let cmd = String::from_utf8_lossy(&p[0..2]).to_string();
        let len = (p[2] as usize) | ((p[3] as usize) << 8);
        if len != p.len() - 4 {
            self.violations
                .push(format!("tamanho errado no comando {cmd}"));
        }
        let resp: String = if cmd == "di" {
            "@EJL ID\r\nMFG:EPSON;CMD:ESCPL2,BDC,D4,D4PX;MDL:L3250 Series;CLS:PRINTER;DES:EPSON L3250 Series;\r\n".into()
        } else if cmd == "||" {
            let rk = (p[4] as u16) | ((p[5] as u16) << 8);
            let c = p[6];
            let sum_ok = p[7] == !c && p[8] == (((c >> 1) & 0x7F) | ((c << 7) & 0x80));
            if rk != self.rkey || !sum_ok {
                "@BDC PS\r\nNA;".into()
            } else if c == b'A' {
                let a = (p[9] as u32) | ((p[10] as u32) << 8);
                format!(
                    "@BDC PS\r\nEE:{a:04X}{:02X};",
                    self.eeprom.get(&a).copied().unwrap_or(0)
                )
            } else if c == b'B' {
                let a = (p[9] as u32) | ((p[10] as u32) << 8);
                if p[12..20] != self.wkey[..] || self.reject_writes {
                    "@BDC PS\r\n||:42:NA;".into()
                } else {
                    self.eeprom.insert(a, p[11]);
                    self.writes += 1;
                    "@BDC PS\r\n||:42:OK;".into()
                }
            } else {
                "@BDC PS\r\nNA;".into()
            }
        } else {
            "NA;".into()
        };
        self.reply(psid, ssid, resp.as_bytes(), 0);
    }
}

#[derive(Clone)]
struct FakePrinter(Rc<RefCell<FakeState>>);

impl RawDevice for FakePrinter {
    fn write(&mut self, data: &[u8], _timeout: Duration) -> std::io::Result<()> {
        let mut st = self.0.borrow_mut();
        st.input.extend_from_slice(data);
        if !st.in_d4 {
            let s = String::from_utf8_lossy(&st.input).to_string();
            if s.contains("@EJL 1284.4\n@EJL\n@EJL\n") {
                st.in_d4 = true;
                st.input.clear();
                for b in [0, 0, 0, 8, 1, 0, 0xC5, 0] {
                    st.out.push_back(b);
                }
            }
            return Ok(());
        }
        while st.input.len() >= 6 {
            let len = ((st.input[2] as usize) << 8) | st.input[3] as usize;
            if st.input.len() < len {
                break;
            }
            let pk: Vec<u8> = st.input.drain(..len).collect();
            st.on_packet(pk[0], pk[1], pk[4], &pk[6..]);
        }
        Ok(())
    }
    fn read(&mut self, _timeout: Duration) -> Vec<u8> {
        let mut st = self.0.borrow_mut();
        if st.out.is_empty() {
            return Vec::new();
        }
        let n = st.out.len().min(st.next_rnd()); // respostas picadas em pedaços
        st.out.drain(..n).collect()
    }
}

fn fake_channel(state: &Rc<RefCell<FakeState>>) -> D4CtrlChannel<FakePrinter> {
    D4CtrlChannel::new(FakePrinter(state.clone()), |_| {}).expect("abrir D4 simulado")
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("reprint-rust-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ---------------------------------------------------------------- testes

#[test]
fn base_de_modelos() {
    assert_eq!(modeldb::count(), 1588);
    assert_eq!(modeldb::writable_count(), 1449);
    let (spec, name) = modeldb::find("EPSON L3250 Series").unwrap();
    assert!(spec.can_write());
    assert_eq!(name, "L3250");
    assert!(modeldb::find("L355").unwrap().0.can_write());
    assert!(modeldb::find("ET 2720").is_some());
    assert!(modeldb::find("modelo-inexistente-xyz").is_none());
    assert_eq!(modeldb::normalize("EPSON L3250 Series"), "L3250");
    // Chave com bytes acima de 127: não pode perder o reset (bug achado no port).
    let (p400, _) = modeldb::find("SC-P400").unwrap();
    assert!(p400.can_write());
    assert_eq!(p400.wkey_bytes().unwrap()[3], 0x86);
    // Plano de reset sem endereços repetidos.
    for name in ["L355", "L3250", "SC-P400"] {
        let plan = modeldb::find(name).unwrap().0.reset_plan();
        let mut addrs: Vec<u32> = plan.iter().map(|c| c.addr).collect();
        addrs.sort_unstable();
        addrs.dedup();
        assert_eq!(addrs.len(), plan.len(), "{name}");
    }
}

#[test]
fn bytes_de_manutencao_e_trava() {
    let now = DateTimeParts {
        year: 2026,
        month: 12,
        day: 8,
        hour: 14,
        minute: 0,
        second: 0,
    };
    let fraca = build_head_cleaning(now, CleaningStrength::Fraca);
    assert!(contains(&fraca, b"CH\x02\x00\x00\x00"));
    assert!(!contains(&fraca, b"JE"));
    for strength in [CleaningStrength::Media, CleaningStrength::Forte] {
        let power = build_head_cleaning(now, strength);
        assert!(contains(&power, b"CH\x02\x00\x00\x10"));
    }
    assert!(contains(
        &build_head_cleaning_group(now, CleaningStrength::Fraca, CleaningGroup::Coloridas),
        b"CH\x02\x00\x00\x02"
    ));
    assert!(contains(
        &build_head_cleaning_group(now, CleaningStrength::Media, CleaningGroup::Preto),
        b"CH\x02\x00\x00\x11"
    ));
    assert!(contains(
        &build_head_cleaning_group(now, CleaningStrength::Media, CleaningGroup::Coloridas),
        b"CH\x02\x00\x00\x12"
    ));
    let nc = build_nozzle_check();
    assert!(contains(&nc, b"VI\x02\x00\x00\x00"));
    assert!(contains(&nc, b"NC\x02\x00\x00\x10"));
    assert!(contains(&nc, b"NC\x02\x00\x00\x00"));
    assert!(nc.ends_with(&[0x0C, 0x1B, 0x00, 0x1B, 0x00]));
    assert!(!contains(&nc, b"JE"));
    assert!(contains(&build_job_end(), b"JE\x01\x00\x00"));

    assert!(is_cleaning_sequence_allowed(CleaningStrength::Fraca, 10));
    assert!(is_cleaning_sequence_allowed(CleaningStrength::Media, 1));
    assert!(!is_cleaning_sequence_allowed(CleaningStrength::Media, 3));
    assert!(is_cleaning_sequence_allowed(CleaningStrength::Forte, 1));
    assert!(!is_cleaning_sequence_allowed(CleaningStrength::Forte, 3));
    assert_eq!(power_cycles(CleaningStrength::Forte, 3), 6);
    assert!(!is_cleaning_sequence_allowed(CleaningStrength::Fraca, 0));
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn status_st2() {
    let mut st = b"\0@BDC ST2\r\n".to_vec();
    st.extend([
        0x09, 0x00, 0x01, 0x01, 0x07, 0x02, 0x01, 0x05, 0x04, 0x01, 0x10,
    ]);
    let p = parse_status(&st).unwrap();
    assert_eq!(p.code, 0x07);
    assert!(p.working() && !p.ready());
    assert_eq!(p.error, Some(5));
    let mut ready = st.clone();
    ready[15] = 0x04;
    let p = parse_status(&ready).unwrap();
    assert!(p.ready() && !p.working());
    assert!(parse_status(b"@BDC PS\r\nNA;").is_none());
    assert!(parse_status(b"").is_none());
    assert!(parse_status(b"BDC ST2\r\n\xff\xff\x01").is_none());
}

#[test]
fn espera_pelo_fim() {
    let config = WaitConfig {
        grace: Duration::from_millis(1),
        poll: Duration::from_millis(1),
        min_cleaning: Duration::from_millis(1),
        max_wait: Duration::from_secs(5),
    };
    let cancel = AtomicBool::new(false);
    let mk = |code: u8| {
        let mut b = b"@BDC ST2\r\n".to_vec();
        b.extend([0x03, 0x00, 0x01, 0x01, code]);
        parse_status(&b)
    };
    // Trabalhando -> pronta -> pronta = terminou.
    let mut seq = vec![mk(0x07), mk(0x04), mk(0x04)].into_iter();
    let (outcome, _, _) = wait_until_finished(
        || seq.next().flatten(),
        config,
        WaitKind::NozzleCheck,
        &cancel,
        |_, _| {},
        |_| {},
    );
    assert_eq!(outcome, WaitOutcome::Finished);
    // Limpeza pronta o tempo todo = comando ignorado, não concluiu.
    let (outcome, _, _) = wait_until_finished(
        || mk(0x04),
        config,
        WaitKind::Cleaning,
        &cancel,
        |_, _| {},
        |_| {},
    );
    assert_eq!(outcome, WaitOutcome::NotStarted);
    // Teste de bicos pronto o tempo todo: folha pode ter impresso sem o
    // ST2 mostrar trabalho; conclui sem confirmação, sem erro falso.
    let (outcome, _, _) = wait_until_finished(
        || mk(0x04),
        config,
        WaitKind::NozzleCheck,
        &cancel,
        |_, _| {},
        |_| {},
    );
    assert_eq!(outcome, WaitOutcome::FinishedUnconfirmed);
    // Teste de bicos trabalhando (0x0F) -> pronta -> pronta = terminou.
    let mut seq = vec![mk(0x0F), mk(0x04), mk(0x04)].into_iter();
    let (outcome, _, _) = wait_until_finished(
        || seq.next().flatten(),
        config,
        WaitKind::NozzleCheck,
        &cancel,
        |_, _| {},
        |_| {},
    );
    assert_eq!(outcome, WaitOutcome::Finished);
    // Sem status 3x = desconhecido.
    let (outcome, _, _) = wait_until_finished(
        || None,
        config,
        WaitKind::Cleaning,
        &cancel,
        |_, _| {},
        |_| {},
    );
    assert_eq!(outcome, WaitOutcome::Unknown);
    // Erro para na hora.
    let (outcome, last, _) = wait_until_finished(
        || mk(0x00),
        config,
        WaitKind::Cleaning,
        &cancel,
        |_, _| {},
        |_| {},
    );
    assert_eq!(outcome, WaitOutcome::Error);
    assert!(last.unwrap().is_error());
}

#[test]
fn d4_e_servico_contra_impressora_simulada() {
    let (spec, name) = modeldb::find("EPSON L3250 Series").unwrap();
    let dir = temp_dir("servico");
    for rev in [0x20u8, 0x10] {
        let state = Rc::new(RefCell::new(FakeState::new(rev)));
        for (i, c) in spec.reset_plan().iter().enumerate() {
            state.borrow_mut().eeprom.insert(c.addr, 0x30 + i as u8);
        }
        let log = |_: String| {};
        {
            let mut channel = fake_channel(&state);
            let mut printer = EpsonPrinter::new(&mut channel, spec, &log);
            let id = printer.read_id_string().unwrap();
            assert!(id.contains("MDL:L3250 Series"), "{id}");
        }
        assert!(!state.borrow().in_d4, "sessão D4 encerrada ao fechar");

        let mut dev = DeviceEntry::usb("fake".into(), None);
        let mut channel = fake_channel(&state);
        let read = service::read_counters(&mut dev, spec, &mut channel, &log);
        assert!(read.ok, "{}", read.message);
        assert!(read
            .cells
            .iter()
            .all(|c| c.current == state.borrow().eeprom.get(&c.addr).copied()));
        drop(channel);

        let before = state.borrow().eeprom.clone();
        let mut channel = fake_channel(&state);
        let reset = service::reset_counters(
            &dev,
            spec,
            &name,
            &mut channel,
            &dir,
            "20261209_120000",
            &log,
        );
        assert!(reset.ok, "{}", reset.message);
        assert!(spec
            .reset_plan()
            .iter()
            .all(|c| state.borrow().eeprom.get(&c.addr) == Some(&c.reset_value)));
        let backup = reset.backup_file.clone().unwrap();
        assert!(backup.exists());
        drop(channel);

        let values = service::load_backup_text(&std::fs::read_to_string(&backup).unwrap());
        assert_eq!(values.len(), before.len());
        assert!(values.iter().all(|(k, v)| before.get(k) == Some(v)));
        let mut channel = fake_channel(&state);
        let restored = service::restore_backup(spec, &values, &mut channel, &log);
        assert!(restored.ok, "{}", restored.message);
        assert!(before
            .iter()
            .all(|(k, v)| state.borrow().eeprom.get(k) == Some(v)));
        drop(channel);

        assert!(
            state.borrow().violations.is_empty(),
            "rev {rev:02X}: {:?}",
            state.borrow().violations
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn casos_de_erro_nao_gravam() {
    let (spec, name) = modeldb::find("L3250").unwrap();
    let dir = temp_dir("erros");
    let state = Rc::new(RefCell::new(FakeState::new(0x20)));
    for c in spec.reset_plan() {
        state.borrow_mut().eeprom.insert(c.addr, 0x33);
    }
    let log = |_: String| {};
    let mut dev = DeviceEntry::usb("fake".into(), None);

    // Modelo errado (outra chave de leitura): leitura falha e reset não grava nada.
    let (wrong, wrong_name) = modeldb::find("L4160").unwrap();
    let mut channel = fake_channel(&state);
    let read = service::read_counters(&mut dev, wrong, &mut channel, &log);
    assert!(!read.ok);
    drop(channel);
    let mut channel = fake_channel(&state);
    let reset = service::reset_counters(
        &dev,
        wrong,
        &wrong_name,
        &mut channel,
        &dir,
        "20261209_120001",
        &log,
    );
    assert!(!reset.ok);
    assert_eq!(state.borrow().writes, 0);
    drop(channel);

    // Impressora recusa gravação: nada muda.
    state.borrow_mut().reject_writes = true;
    let snap = state.borrow().eeprom.clone();
    let mut channel = fake_channel(&state);
    let reset = service::reset_counters(
        &dev,
        spec,
        &name,
        &mut channel,
        &dir,
        "20261209_120002",
        &log,
    );
    assert!(!reset.ok);
    assert_eq!(state.borrow().eeprom, snap);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn snmp_codifica_e_interpreta() {
    let (pkt, rid) = snmp::build_get(snmp::OID_SYS_DESCR, "public").unwrap();
    assert!(!pkt.is_empty() && rid >= 0);
    assert!(snmp::encode_oid("1.3.6.1.2.1.1.1.0").is_some());
    assert!(snmp::encode_oid("lixo").is_none());
    assert!(snmp::encode_oid("9.9.9").is_none());
    assert!(snmp::parse(&pkt).is_none()); // GetRequest não é GetResponse
    assert!(snmp::parse(&[]).is_none());
    assert!(snmp::parse(&[0x30, 0x82, 0xFF]).is_none()); // truncado: sem pânico
}

#[test]
fn snmp_contra_servidor_local() {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    // O cliente manda para a porta 161; aqui testamos parse de uma resposta montada
    // e o canal com um servidor na porta efêmera via get direto não é possível,
    // então validamos o round-trip BER de uma GetResponse sintética.
    drop(server);
    let _ = port;
    let resp = build_snmp_response(12345, b"EPSON L355");
    let parsed = snmp::parse(&resp).unwrap();
    assert_eq!(parsed.request_id, 12345);
    assert_eq!(parsed.error_status, 0);
    assert_eq!(parsed.value, b"EPSON L355");
}

fn build_snmp_response(req_id: i32, value: &[u8]) -> Vec<u8> {
    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut b = vec![tag, content.len() as u8];
        b.extend_from_slice(content);
        b
    }
    fn int(v: i32) -> Vec<u8> {
        tlv(0x02, &v.to_be_bytes())
    }
    let oid = snmp::encode_oid(snmp::OID_SYS_DESCR).unwrap();
    let varbind = tlv(0x30, &[oid, tlv(0x04, value)].concat());
    let vbl = tlv(0x30, &varbind);
    let pdu = tlv(0xA2, &[int(req_id), int(0), int(0), vbl].concat());
    tlv(0x30, &[int(0), tlv(0x04, b"public"), pdu].concat())
}

#[test]
fn rede_raw_e_lpr_locais() {
    // RAW: servidor recebe exatamente os bytes.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).unwrap();
        buf
    });
    reprint_reset::netmaint::send_raw("127.0.0.1".parse().unwrap(), port, b"ABC\x1b@").unwrap();
    assert_eq!(handle.join().unwrap(), b"ABC\x1b@");

    // LPR: servidor confirma cada comando com 0 e guarda tudo.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        use std::io::BufRead;
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut all = Vec::new();
        // Servidor LPR mínimo: confirma cada comando/arquivo com um byte 0.
        for _ in 0..3 {
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).unwrap();
            all.extend_from_slice(&line);
            reader.get_mut().write_all(&[0]).unwrap();
            let text = String::from_utf8_lossy(&line).to_string();
            if text.starts_with('\u{2}') || text.starts_with('\u{3}') {
                if let Some(len) = text[1..]
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                {
                    let mut data = vec![0u8; len + 1];
                    reader.read_exact(&mut data).unwrap();
                    all.extend_from_slice(&data);
                    reader.get_mut().write_all(&[0]).unwrap();
                }
            }
        }
        all
    });
    let result =
        reprint_reset::netmaint::send_lpr_port("127.0.0.1".parse().unwrap(), port, b"DADOS");
    let received = handle.join().unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert!(contains(&received, b"PASSTHRU"));
    assert!(
        contains(&received, b"DADOS"),
        "recebido: {:?}",
        String::from_utf8_lossy(&received)
    );
}

#[test]
fn backup_parse() {
    let values = service::load_backup_text(
        "# comentario\n0x001C=0x2A  # Waste counter\n0x1D=0x00\nlixo\n=0x10\n0xZZ=0x10\n0x20=0x1FF\n",
    );
    assert_eq!(values.len(), 2);
    assert_eq!(values[&0x1C], 0x2A);
    assert_eq!(values[&0x1D], 0x00);
    assert_eq!(
        parse_eeprom_reply("@BDC PS\r\nEE:001C2A;"),
        Some((0x1C, 0x2A))
    );
    assert_eq!(parse_eeprom_reply("NA;"), None);
    let id = parse_ieee1284("MFG:EPSON;MDL:L355 Series;CLS:PRINTER;");
    assert_eq!(id["MDL"], "L355 Series");
}

/// Fuzz determinístico: nenhum parser pode entrar em pânico com lixo aleatório.
#[test]
fn parsers_aguentam_lixo() {
    let mut state = 0x1234_5678_9ABC_DEF0u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..20_000 {
        let len = (next() % 128) as usize;
        let mut buf = vec![0u8; len];
        for b in &mut buf {
            *b = next() as u8;
        }
        // Às vezes injeta cabeçalhos válidos para exercitar os caminhos internos.
        if len > 16 && next() % 2 == 0 {
            buf[..9].copy_from_slice(b"BDC ST2\r\n");
        }
        if len > 8 && next() % 3 == 0 {
            buf[0] = 0x30;
        }
        let _ = parse_status(&buf);
        let _ = snmp::parse(&buf);
        let text = String::from_utf8_lossy(&buf);
        let _ = parse_eeprom_reply(&text);
        let _ = parse_ieee1284(&text);
        let _ = service::load_backup_text(&text);
        let _ = modeldb::find(&text);
        let _ = modeldb::normalize(&text);
    }
}

#[test]
fn cli_trava_de_seguranca() {
    let exe = env!("CARGO_BIN_EXE_ReprintResetRust");
    let out = std::process::Command::new(exe)
        .args([
            "limpar",
            "--forca",
            "forte",
            "--vezes",
            "3",
            "--ip",
            "127.0.0.1",
            "--confirmo",
            "--conferi-tanques-e-almofada",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("trava de segurança"));
    let out = std::process::Command::new(exe)
        .args(["modelo", "L355"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Reset: sim"));
}

// ---------------------------------------------------------------- atualização

struct FakeHttp {
    routes: HashMap<String, Vec<u8>>,
}

impl reprint_reset::update::HttpClient for FakeHttp {
    fn get(&mut self, url: &str) -> Result<Vec<u8>, String> {
        self.routes
            .get(url)
            .cloned()
            .ok_or_else(|| format!("404 simulado: {url}"))
    }
}

fn fake_release_json(tag: &str) -> String {
    format!(
        r#"{{"tag_name":"{tag}","assets":[
          {{"name":"ReprintResetRust.exe","browser_download_url":"https://example.test/ReprintResetRust.exe"}},
          {{"name":"ReprintResetRust.exe.sha256","browser_download_url":"https://example.test/ReprintResetRust.exe.sha256"}}
        ]}}"#
    )
}

#[test]
fn atualizacao_versao_e_json() {
    use reprint_reset::update::{parse_release_json, Version};
    assert!(Version::parse("2.0.0").unwrap() > Version::parse("2.0.0-alpha.2").unwrap());
    assert!(Version::parse("v2.0.0-alpha.10").unwrap() > Version::parse("2.0.0-alpha.2").unwrap());
    assert!(Version::parse("2.1.0").unwrap() > Version::parse("2.0.9").unwrap());
    assert!(Version::parse("lixo").is_none());
    let release = parse_release_json(&fake_release_json("v2.1.0")).unwrap();
    assert_eq!(release.tag, "v2.1.0");
    assert!(release.exe_url.ends_with("ReprintResetRust.exe"));
    assert!(release.sha256_url.ends_with(".sha256"));
    assert!(parse_release_json("{}").is_none());
    assert!(parse_release_json("não é json").is_none());
}

#[test]
fn atualizacao_sha256() {
    use reprint_reset::update::{parse_sha256_file, sha256_hex};
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        parse_sha256_file(&format!("{}  ReprintResetRust.exe\n", sha256_hex(b"abc"))),
        Some(sha256_hex(b"abc"))
    );
    assert!(parse_sha256_file("xyz").is_none());
}

#[test]
fn atualizacao_instala_e_confere() {
    use reprint_reset::update::{check_latest, download_and_install, sha256_hex, Version};
    let dir = temp_dir("update");
    let exe = dir.join("ReprintResetRust.exe");
    std::fs::write(&exe, b"MZ versao antiga").unwrap();
    let new_exe = b"MZ versao nova de verdade".to_vec();
    let mut http = FakeHttp {
        routes: HashMap::from([
            (
                "https://api.test/latest".to_string(),
                fake_release_json("v9.9.9").into_bytes(),
            ),
            (
                "https://example.test/ReprintResetRust.exe".to_string(),
                new_exe.clone(),
            ),
            (
                "https://example.test/ReprintResetRust.exe.sha256".to_string(),
                format!("{}  ReprintResetRust.exe\n", sha256_hex(&new_exe)).into_bytes(),
            ),
        ]),
    };
    let current = Version::parse("2.0.0-alpha.2").unwrap();
    let release = check_latest(&mut http, "https://api.test/latest", &current)
        .unwrap()
        .expect("release nova");
    let old = download_and_install(&mut http, &release, &exe).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), new_exe);
    assert_eq!(std::fs::read(&old).unwrap(), b"MZ versao antiga");
    reprint_reset::update::cleanup_old_exe(&exe);
    assert!(!old.exists());

    // Versão igual/menor não atualiza.
    let mut http2 = FakeHttp {
        routes: HashMap::from([(
            "https://api.test/latest".to_string(),
            fake_release_json("v2.0.0-alpha.2").into_bytes(),
        )]),
    };
    assert!(
        check_latest(&mut http2, "https://api.test/latest", &current)
            .unwrap()
            .is_none()
    );

    // SHA errado: não troca o executável.
    let mut http3 = FakeHttp {
        routes: HashMap::from([
            (
                "https://example.test/ReprintResetRust.exe".to_string(),
                b"MZ adulterado".to_vec(),
            ),
            (
                "https://example.test/ReprintResetRust.exe.sha256".to_string(),
                format!("{}  ReprintResetRust.exe\n", sha256_hex(b"outra coisa")).into_bytes(),
            ),
        ]),
    };
    assert!(download_and_install(&mut http3, &release, &exe).is_err());
    assert_eq!(std::fs::read(&exe).unwrap(), new_exe);
    let _ = std::fs::remove_dir_all(&dir);
}
