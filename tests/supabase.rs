// SPDX-License-Identifier: AGPL-3.0-or-later
use reprint_reset::os_store::{
    append_order, Customer, DeviceKind, NewServiceOrder, OrderStatus, Printer,
};
use reprint_reset::supabase::{login_with, orders_payload, session_info, sync_with, Transport};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprint-supabase-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct Fake {
    responses: Mutex<Vec<(u16, String)>>,
    requests: Mutex<Vec<(String, String, String)>>,
}

impl Fake {
    fn new(responses: Vec<(u16, &str)>) -> Self {
        Self {
            responses: Mutex::new(
                responses
                    .into_iter()
                    .map(|(s, b)| (s, b.to_string()))
                    .collect(),
            ),
            requests: Mutex::new(Vec::new()),
        }
    }
}

impl Transport for Fake {
    fn post_json(&self, url: &str, body: &str, headers: &str) -> Result<(u16, String), String> {
        self.requests.lock().unwrap().push((
            url.to_string(),
            body.to_string(),
            headers.to_string(),
        ));
        let mut responses = self.responses.lock().unwrap();
        if responses.is_empty() {
            return Err("sem resposta simulada".to_string());
        }
        Ok(responses.remove(0))
    }
}

fn sample_order(dir: &Path) {
    let mut new = NewServiceOrder {
        created_at: "2026-12-10 12:00:00".into(),
        customer: Customer {
            name: "Maria \"Teste\"".into(),
            phone: "91999990001".into(),
        },
        printer: Printer {
            serial: "X123".into(),
            model: "L455".into(),
        },
        device_kind: DeviceKind::Impressora,
        device_code: String::new(),
        device_description: String::new(),
        reported_defect: "Falha".into(),
        service_done: "Limpeza".into(),
        value_cents: 20000,
        paid_cents: 5000,
        due_date: "20/12/2026".into(),
        status: OrderStatus::Concluida,
        notes: "obs".into(),
    };
    append_order(dir, new.clone()).unwrap();
    new.due_date = String::new();
    new.status = OrderStatus::Aberta;
    append_order(dir, new).unwrap();
}

#[test]
fn login_e_upsert_das_os() {
    let dir = temp_dir("login-upsert");
    sample_order(&dir);
    let fake = Fake::new(vec![
        (
            200,
            r#"{"access_token":"acc-1","refresh_token":"ref-1","expires_in":3600,"user":{"email":"enzo@example.com"}}"#,
        ),
        (201, ""),
    ]);
    let session = login_with(&dir, "enzo@example.com", "senha", &fake, 1_000).unwrap();
    assert_eq!(session.expires_at_unix, 4_600);
    assert!(!session.install_id.is_empty());
    // A senha nunca é gravada no arquivo de sessão.
    let saved = std::fs::read_to_string(dir.join("supabase_sessao.json")).unwrap();
    assert!(!saved.contains("senha"));

    let report = sync_with(&dir, &fake, 1_100, "2026-12-10 12:05:00").unwrap();
    assert_eq!(report.orders, 2);
    assert_eq!(report.email, "enzo@example.com");
    assert_eq!(
        session_info(&dir).unwrap().last_sync_at,
        "2026-12-10 12:05:00"
    );

    let requests = fake.requests.lock().unwrap();
    assert!(requests[0].0.contains("/auth/v1/token?grant_type=password"));
    assert!(requests[0].2.contains("apikey: sb_publishable_"));
    assert!(requests[1]
        .0
        .contains("/rest/v1/ordens_servico?on_conflict=owner_id,origem_id"));
    assert!(requests[1].2.contains("Authorization: Bearer acc-1"));
    assert!(requests[1]
        .2
        .contains("Prefer: resolution=merge-duplicates,return=minimal"));
    assert!(requests[1].1.contains("\"origem_id\":"));
    assert!(requests[1].1.contains(":1\""));
    assert!(requests[1].1.contains("\"vencimento\":\"2026-12-20\""));
    assert!(requests[1].1.contains("\"vencimento\":null"));
    assert!(requests[1].1.contains("\"status_os\":\"concluida\""));
    assert!(requests[1].1.contains("Maria \\\"Teste\\\""));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn token_expirado_renova_e_401_repete_uma_vez() {
    let dir = temp_dir("refresh");
    sample_order(&dir);
    let fake = Fake::new(vec![
        (
            200,
            r#"{"access_token":"acc-velho","refresh_token":"ref-1","expires_in":10}"#,
        ),
        (
            200,
            r#"{"access_token":"acc-novo","refresh_token":"ref-2","expires_in":3600}"#,
        ),
        (401, r#"{"message":"JWT expired"}"#),
        (
            200,
            r#"{"access_token":"acc-novo2","refresh_token":"ref-3","expires_in":3600}"#,
        ),
        (204, ""),
    ]);
    login_with(&dir, "enzo@example.com", "senha", &fake, 1_000).unwrap();
    // now=2000: expirou, renova antes; o upsert toma 401 e renova de novo.
    let report = sync_with(&dir, &fake, 2_000, "2026-12-10 13:00:00").unwrap();
    assert_eq!(report.orders, 2);
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(requests[1].0.contains("grant_type=refresh_token"));
    assert!(requests[4].2.contains("Authorization: Bearer acc-novo2"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn login_recusado_e_sem_sessao() {
    let dir = temp_dir("erros");
    let fake = Fake::new(vec![(400, r#"{"error":"invalid_grant"}"#)]);
    let err = login_with(&dir, "enzo@example.com", "errada", &fake, 1_000).unwrap_err();
    assert!(err.contains("confira e-mail e senha"));
    assert!(session_info(&dir).is_none());
    let err = sync_with(&dir, &fake, 1_000, "").unwrap_err();
    assert!(err.contains("entre no Supabase"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn payload_vazio_e_codigo_so_para_nao_impressora() {
    assert_eq!(orders_payload(&[], "inst"), "[]");
    let dir = temp_dir("payload");
    sample_order(&dir);
    let db = reprint_reset::os_store::load(&dir).unwrap();
    let payload = orders_payload(&db.orders, "inst");
    assert!(payload.contains("\"origem_id\":\"inst:1\""));
    assert!(payload.contains("\"dispositivo_codigo\":\"\""));
    assert!(payload.contains("\"dispositivo_serial\":\"X123\""));
    let _ = std::fs::remove_dir_all(&dir);
}
