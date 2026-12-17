//! Settings' pages that read a gateway or the core, against the core's fake gateway
//! (`tools/fake-gateway`, the one the app's live tests run): Status & usage's reads and the scope
//! guard around them, and the Bot relay switch.

use fake_gateway::support::{self, FakeOptions, client_with, gateway};
use hermes_desktop_portable::{
    settings_device::{RelayDetail, relay_detail, set_relay},
    settings_status::{
        Load, LogFilter, StatusData, StatusPage, StatusRead, StatusScope, StatusTab, read,
    },
};

fn scope(gateway: &str, profile: &str) -> Option<StatusScope> {
    Some(StatusScope {
        gateway: gateway.into(),
        profile: profile.into(),
    })
}

/// Reads what the page asks for, as the gateway worker does, and hands the answer back.
async fn run(
    page: &mut StatusPage,
    client: &hermes_core::HermesClient,
    request: StatusRead,
) -> bool {
    let ticket = page.begin(request.clone()).expect("a scope");
    let scope = page.scope.clone().unwrap();
    let result = read(client, scope.gateway, scope.profile, request).await;
    page.finish(ticket, result)
}

#[tokio::test]
async fn status_and_usage_reads_each_tab_for_the_selected_profile() {
    let (fake, client, _) = support::connected(FakeOptions::default()).await;
    fake.state.lock().unwrap().ops.logs_by_file.insert(
        "gateway".into(),
        vec![
            "2026-11-14 INFO telegram connected".into(),
            "2026-11-14 ERROR rpc failed".into(),
            "2026-11-14 ERROR disk full".into(),
        ],
    );
    let mut page = StatusPage::default();
    page.set_scope(scope("g1", "default"));

    let first = page.select(StatusTab::Overview).unwrap();
    assert!(run(&mut page, &client, first).await);
    let Some(Load::Loaded(status)) = &page.overview else {
        panic!("{:?}", page.overview)
    };
    assert_eq!(status.version, "1.9.0");
    assert_eq!(status.platforms.len(), 2);

    let system = page.select(StatusTab::System).unwrap();
    assert!(run(&mut page, &client, system).await);
    assert!(matches!(&page.system, Some(Load::Loaded(stats)) if stats.os == "Linux"));

    let usage = page.select(StatusTab::Usage).unwrap();
    assert_eq!(usage, StatusRead::Usage(30));
    assert!(run(&mut page, &client, usage).await);
    assert!(
        matches!(&page.usage, Some(Load::Loaded(usage)) if usage.totals.total_sessions == 4 && usage.period_days == 30)
    );
    assert!(run(&mut page, &client, StatusRead::Usage(90)).await);
    assert!(matches!(&page.usage, Some(Load::Loaded(usage)) if usage.period_days == 90));

    // Logs: the file, level and text the filter names, the level `ALL` sending none.
    let filter = LogFilter {
        file: "gateway".into(),
        level: "ERROR".into(),
        search: " disk ".into(),
    };
    assert!(run(&mut page, &client, StatusRead::Logs(filter)).await);
    assert!(
        matches!(&page.logs, Some(Load::Loaded(logs)) if logs.lines == ["2026-11-14 ERROR disk full"])
    );
    {
        let state = fake.state.lock().unwrap();
        let asked = state.ops.logs_requests.last().unwrap();
        assert_eq!(asked.get("file").map(String::as_str), Some("gateway"));
        assert_eq!(asked.get("level").map(String::as_str), Some("ERROR"));
        assert_eq!(asked.get("search").map(String::as_str), Some("disk"));
        assert_eq!(asked.get("lines").map(String::as_str), Some("200"));
    }
    let every = LogFilter {
        file: "gateway".into(),
        ..LogFilter::default()
    };
    assert!(run(&mut page, &client, StatusRead::Logs(every)).await);
    assert!(matches!(&page.logs, Some(Load::Loaded(logs)) if logs.lines.len() == 3));
    assert_eq!(
        fake.state
            .lock()
            .unwrap()
            .ops
            .logs_requests
            .last()
            .unwrap()
            .get("level"),
        None
    );
    assert!(fake.state.lock().unwrap().violations.is_empty());
}

#[tokio::test]
async fn a_failed_read_says_why_on_its_tab_only() {
    let (fake, client, _) = support::connected(FakeOptions::default()).await;
    fake.state
        .lock()
        .unwrap()
        .disabled_rest_routes
        .insert("/api/system/stats".into());
    let mut page = StatusPage::default();
    page.set_scope(scope("g1", "default"));
    assert!(run(&mut page, &client, StatusRead::System).await);
    assert!(
        matches!(&page.system, Some(Load::Failed(message)) if message.contains("too old")),
        "{:?}",
        page.system
    );
    assert!(run(&mut page, &client, StatusRead::Overview).await);
    assert!(matches!(&page.overview, Some(Load::Loaded(_))));

    // A gateway reached with a ticket has no REST API to read.
    let mut ticket = gateway("t1", &fake.endpoint(), Some("ticket-1"));
    ticket.credential_kind = "ticket".into();
    let (ticket_client, _) = client_with(&[ticket]);
    ticket_client.connect("t1".into()).await.unwrap();
    page.set_scope(scope("t1", "default"));
    assert!(run(&mut page, &ticket_client, StatusRead::Overview).await);
    assert!(
        matches!(&page.overview, Some(Load::Failed(message)) if message.contains("REST API")),
        "{:?}",
        page.overview
    );
}

#[tokio::test]
async fn an_answer_that_arrives_after_a_profile_switch_is_not_shown() {
    let (_fake, client, _) = support::connected(FakeOptions::default()).await;
    let mut page = StatusPage::default();
    page.set_scope(scope("g1", "default"));
    let ticket = page.begin(StatusRead::Overview).unwrap();
    let answer = read(&client, "g1".into(), "default".into(), StatusRead::Overview).await;
    assert!(matches!(answer, Ok(StatusData::Overview(_))));

    // The owner picked another profile while it was on its way.
    page.set_scope(scope("g1", "work"));
    assert!(!page.finish(ticket, answer));
    assert_eq!(page.overview, None);
}

#[tokio::test]
async fn the_bot_relay_switch_turns_the_cores_relay_on_and_off() {
    let (_fake, client, _) = support::connected(FakeOptions::default()).await;
    assert!(!client.bot_relay_status().enabled);

    let on = set_relay(client.clone(), true).await;
    assert!(on.enabled);
    assert_ne!(relay_detail(true, Some(&on)), RelayDetail::Starting);

    let off = set_relay(client.clone(), false).await;
    assert!(!off.enabled);
    assert_eq!(relay_detail(false, Some(&off)), RelayDetail::Off);
}
