// SPDX-License-Identifier: AGPL-3.0-or-later
use reprint_reset::os_store::{
    append_order, device_by_serial, export_finance, finance_export_path, finance_status,
    format_money, history_by_device_code, history_by_serial, load, normalize_due_date,
    parse_money_cents, register_customer_device, return_stats, save_draft, search_orders,
    store_path, take_draft, update_order_finance, Customer, DeviceKind, NewDevice, NewServiceOrder,
    OrderStatus, OsDraft, Printer,
};
use std::path::PathBuf;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprint-os-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn sample(serial: &str, name: &str, phone: &str) -> NewServiceOrder {
    NewServiceOrder {
        created_at: "2026-12-09 18:49:22".into(),
        customer: Customer {
            name: name.into(),
            phone: phone.into(),
        },
        printer: Printer {
            serial: serial.into(),
            model: "L455".into(),
        },
        device_kind: DeviceKind::Impressora,
        device_code: String::new(),
        device_description: String::new(),
        reported_defect: "Magenta falhando \"muito\"\nsegunda linha \\ teste".into(),
        service_done: "Limpeza e teste de bicos".into(),
        value_cents: 15050,
        paid_cents: 0,
        due_date: String::new(),
        status: OrderStatus::Aberta,
        notes: "Obs. com acento: almofada trocada 😀".into(),
    }
}

#[test]
fn os_salvar_reler_buscar_e_historico() {
    let dir = temp_dir("crud");
    let first = append_order(&dir, sample("X123456789", "Maria Silva", "(91) 99999-0001")).unwrap();
    assert_eq!(first.number, 1);
    let mut second_new = sample("x123456789", "Maria Silva", "91 99999 0001");
    second_new.status = OrderStatus::Entregue;
    second_new.service_done = "Troca da almofada".into();
    let second = append_order(&dir, second_new).unwrap();
    assert_eq!(second.number, 2);
    append_order(&dir, sample("Y987654321", "João Souza", "(94) 98888-0002")).unwrap();

    let db = load(&dir).unwrap();
    assert_eq!(db.orders.len(), 3);
    assert_eq!(db.customers.len(), 2);
    assert_eq!(db.printers.len(), 2);
    assert_eq!(db.ignored_lines, 0);
    // Escape de aspas, quebra de linha, barra, acento e emoji sobrevive.
    assert_eq!(
        db.orders[0].reported_defect,
        sample("X", "A", "").reported_defect
    );
    assert!(db.orders[0].notes.contains('😀'));

    assert_eq!(history_by_serial(&db.orders, "X123-456789").len(), 2);
    assert_eq!(history_by_serial(&db.orders, "inexistente").len(), 0);
    assert_eq!(search_orders(&db.orders, "maria").len(), 2);
    assert_eq!(search_orders(&db.orders, "999990001").len(), 2);
    assert_eq!(search_orders(&db.orders, "joao").len(), 1);
    assert_eq!(search_orders(&db.orders, "Y98765").len(), 1);
    assert_eq!(search_orders(&db.orders, "").len(), 3);
    assert_eq!(search_orders(&db.orders, "")[0].number, 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn os_arquivo_corrompido_parcial_nao_perde_validas() {
    let dir = temp_dir("corrupt");
    append_order(&dir, sample("X123456789", "Maria", "1")).unwrap();
    // Simula queda no meio da gravação da próxima linha (sem newline final).
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(store_path(&dir))
        .unwrap();
    f.write_all(b"{\"tipo\":\"os\",\"numero\":2,\"cliente_nome\":\"cort")
        .unwrap();
    drop(f);

    let db = load(&dir).unwrap();
    assert_eq!(db.orders.len(), 1);
    assert_eq!(db.ignored_lines, 1);

    // Salvar depois da corrupção isola a linha truncada e continua a sequência.
    let next = append_order(&dir, sample("X123456789", "Maria", "1")).unwrap();
    assert_eq!(next.number, 2);
    let db = load(&dir).unwrap();
    assert_eq!(db.orders.len(), 2);
    assert_eq!(db.ignored_lines, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn os_validacao_e_valor() {
    let dir = temp_dir("validacao");
    let mut bad = sample("", "", "");
    bad.printer.model.clear();
    assert!(append_order(&dir, bad).is_err());

    assert_eq!(parse_money_cents("").unwrap(), 0);
    assert_eq!(parse_money_cents("150").unwrap(), 15000);
    assert_eq!(parse_money_cents("150,50").unwrap(), 15050);
    assert_eq!(parse_money_cents("R$ 1.250,00").unwrap(), 125000);
    assert_eq!(parse_money_cents("150.5").unwrap(), 15050);
    assert!(parse_money_cents("-10").is_err());
    assert!(parse_money_cents("abc").is_err());
    assert_eq!(format_money(15050), "R$ 150,50");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn codigo_gerado_unico_entre_reinicializacoes() {
    let dir = temp_dir("codigo");
    let customer = Customer {
        name: "Maria Silva".into(),
        phone: "(91) 99999-0001".into(),
    };
    let pc = register_customer_device(
        &dir,
        NewDevice {
            customer: customer.clone(),
            kind: DeviceKind::Computador,
            serial: String::new(),
            description: "Notebook Dell Inspiron".into(),
            code: String::new(),
        },
    )
    .unwrap();
    assert_eq!(pc.code, "DEV-000001");

    // "Reinicia" o armazenamento: relê do disco e cadastra outro dispositivo
    // do mesmo cliente; o código não pode repetir.
    let db = load(&dir).unwrap();
    assert_eq!(db.devices.len(), 1);
    assert_eq!(db.device_counter, 1);
    let outro = register_customer_device(
        &dir,
        NewDevice {
            customer: customer.clone(),
            kind: DeviceKind::Outro,
            serial: String::new(),
            description: "Monitor LG 24".into(),
            code: String::new(),
        },
    )
    .unwrap();
    assert_eq!(outro.code, "DEV-000002");
    assert_ne!(pc.code, outro.code);

    // OS para o computador usa o código gerado e é achável por ele.
    let mut order = sample("", "Maria Silva", "(91) 99999-0001");
    order.printer.model.clear();
    order.device_kind = DeviceKind::Computador;
    order.device_code = pc.code.clone();
    order.device_description = pc.description.clone();
    let saved = append_order(&dir, order).unwrap();
    assert_eq!(saved.device.code, "DEV-000001");

    let db = load(&dir).unwrap();
    assert_eq!(db.customers.len(), 1);
    assert_eq!(db.devices.len(), 2);
    assert_eq!(search_orders(&db.orders, "DEV-000001").len(), 1);
    assert_eq!(search_orders(&db.orders, "dev000001").len(), 1);
    assert_eq!(history_by_device_code(&db.orders, "DEV-000001").len(), 1);

    // Impressora do mesmo cliente entra pelo serial, sem consumir código.
    let printer = register_customer_device(
        &dir,
        NewDevice {
            customer,
            kind: DeviceKind::Impressora,
            serial: "X123456789".into(),
            description: "Epson L455".into(),
            code: String::new(),
        },
    )
    .unwrap();
    assert_eq!(printer.code, "X123456789");
    let db = load(&dir).unwrap();
    assert_eq!(db.devices.len(), 3);
    assert_eq!(db.device_counter, 2);
    assert_eq!(
        device_by_serial(&db, "x123456789").map(|d| d.customer.name.as_str()),
        Some("Maria Silva")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn estatisticas_de_retorno_cliente_e_dispositivo() {
    let dir = temp_dir("retorno");
    append_order(&dir, sample("X123456789", "Maria Silva", "(91) 99999-0001")).unwrap();
    append_order(&dir, sample("X123456789", "Maria Silva", "(91) 99999-0001")).unwrap();
    append_order(&dir, sample("Y987654321", "Maria Silva", "(91) 99999-0001")).unwrap();
    append_order(&dir, sample("Z111222333", "João Souza", "(94) 98888-0002")).unwrap();

    let db = load(&dir).unwrap();
    let stats = return_stats(&db, "Maria Silva", "(91) 99999-0001", "", "X123456789");
    assert_eq!(stats.customer_orders, 3);
    assert_eq!(stats.device_orders, 2);
    // Por telefone mesmo com nome digitado diferente.
    let by_phone = return_stats(&db, "Maria S.", "91999990001", "", "Y987654321");
    assert_eq!(by_phone.customer_orders, 3);
    assert_eq!(by_phone.device_orders, 1);
    let none = return_stats(&db, "Novo Cliente", "", "", "SEM12345");
    assert_eq!(none.customer_orders, 0);
    assert_eq!(none.device_orders, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rascunho_de_os_atravessa_o_reinicio_e_e_apagado() {
    let dir = temp_dir("rascunho");
    let draft = OsDraft {
        customer: "Cliente \"Teste\"".into(),
        phone: "91999990000".into(),
        kind: DeviceKind::Computador,
        code: "DEV-000007".into(),
        serial: String::new(),
        description: "Notebook".into(),
        defect: "Não liga\nsegunda linha".into(),
        service: String::new(),
        value: "150,00".into(),
        paid: "50,00".into(),
        due_date: "20/12/2026".into(),
        status: OrderStatus::Concluida,
        notes: "Obs. 😀".into(),
        search: String::new(),
    };
    assert!(!draft.is_empty());
    save_draft(&dir, &draft).unwrap();
    assert_eq!(take_draft(&dir), Some(draft));
    // Uso único: segunda leitura não encontra mais o arquivo.
    assert_eq!(take_draft(&dir), None);
    assert!(OsDraft::default().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn financeiro_pago_vencimento_e_exportacao() {
    let dir = temp_dir("financeiro");
    // OS antiga sem campos financeiros continua legível (nada pago).
    let mut first = sample("X123456789", "Maria Silva", "(91) 99999-0001");
    first.paid_cents = 5050;
    first.due_date = "20/12/2026".into();
    let saved = append_order(&dir, first).unwrap();
    assert_eq!(saved.paid_cents, 5050);
    assert_eq!(saved.due_date, "2026-12-20");
    assert_eq!(saved.balance_cents(), 10000);

    let mut second = sample("Y987654321", "João Souza", "(94) 98888-0002");
    second.value_cents = 20000;
    second.paid_cents = 20000;
    append_order(&dir, second).unwrap();

    // Exportação automática ao salvar, sem serial e com resumo/saldo.
    let export = std::fs::read_to_string(finance_export_path(&dir)).unwrap();
    assert!(export.contains("\"schema\": \"reprint-financas/v1\""));
    assert!(export.contains("\"cliente\": \"Maria Silva\""));
    assert!(export.contains("\"saldo_centavos\": 10000"));
    assert!(export.contains("\"vencimento\": \"2026-12-20\""));
    assert!(export.contains("\"a_receber_centavos\": 10000"));
    assert!(export.contains("\"situacao_financeira\": \"quitado\""));
    assert!(!export.contains("X123456789"));
    assert!(!export.contains("almofada trocada"));

    // Atualizar a cobrança depois: quita a OS e regenera a exportação.
    let updated = update_order_finance(&dir, 1, 15050, "", "2026-12-21 10:00:00").unwrap();
    assert_eq!(updated.balance_cents(), 0);
    let db = load(&dir).unwrap();
    assert_eq!(db.orders[0].paid_cents, 15050);
    assert_eq!(finance_status(&db.orders[0], "2026-12-21"), "quitado");
    let export = std::fs::read_to_string(finance_export_path(&dir)).unwrap();
    assert!(export.contains("\"a_receber_centavos\": 0"));
    assert!(export.contains("\"cobrancas_abertas\": 0"));

    // Exportação manual com data de hoje marca vencido.
    let mut third = sample("Z111222333", "Ana Lima", "(91) 97777-0003");
    third.value_cents = 8000;
    third.due_date = "2026-12-15".into();
    append_order(&dir, third).unwrap();
    let path = export_finance(&dir, "2026-12-21 11:00:00", "2026-12-21").unwrap();
    let export = std::fs::read_to_string(path).unwrap();
    assert!(export.contains("\"situacao_financeira\": \"vencido\""));
    assert!(export.contains("\"vencido_centavos\": 8000"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn financeiro_validacao_e_datas() {
    let dir = temp_dir("financeiro-validacao");
    assert_eq!(normalize_due_date("").unwrap(), "");
    assert_eq!(normalize_due_date("5/1/2027").unwrap(), "2027-01-05");
    assert_eq!(normalize_due_date("2027-01-05").unwrap(), "2027-01-05");
    assert_eq!(normalize_due_date("29/02/2028").unwrap(), "2028-02-29");
    assert!(normalize_due_date("29/02/2026").is_err());
    assert!(normalize_due_date("31/04/2026").is_err());
    assert!(normalize_due_date("20-12-2026").is_err());
    assert!(normalize_due_date("amanhã").is_err());

    let mut bad = sample("X123456789", "Maria", "1");
    bad.paid_cents = bad.value_cents + 1;
    assert!(append_order(&dir, bad).is_err());

    let saved = append_order(&dir, sample("X123456789", "Maria", "1")).unwrap();
    assert!(update_order_finance(&dir, saved.number, 999999, "", "2026-12-10 10:00:00").is_err());
    assert!(update_order_finance(&dir, 999, 0, "", "2026-12-10 10:00:00").is_err());
    assert!(
        update_order_finance(&dir, saved.number, 0, "31/02/2026", "2026-12-10 10:00:00").is_err()
    );
    let _ = std::fs::remove_dir_all(&dir);
}
