mod support;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{SecondsFormat, TimeDelta, Utc};
use gpui_kit::{
    AppContext as _, ElementId, Entity, Hsla, Modifiers, Pixels, SharedString, TestAppContext,
    VisualTestContext, WindowOptions,
    component::{ActiveTheme as _, Colorize as _, WindowExt as _, table::TableDelegate as _},
    px,
    test::TestWindowExt as _,
};
use kubepulse_cluster::{
    BlockedPod, ConnectionState, DrainError, DrainOptions, DrainStatus, EventRecord,
    ForwardFailure, ForwardKind, ForwardRequest, ForwardState, ObjectError, ObjectTarget,
    PrinterColumn, RawObject, Refusal, ResourceKind, WatchEvent,
};
use kubepulse_extension_api::{
    ColumnContribution, ColumnSource, Contributions, DetailTabContribution, ExtensionRequest,
    FormField, FormFieldKind, KindRef, UiNode,
};
use kubepulse_extension_host::ContributionSet;
use kubepulse_store::{
    Cell, SortDirection, SortKey, WatchSource,
    health::Health,
    pod::ContainerKind,
    synthetic::{SyntheticCluster, pod, pod_kind},
};
use kubepulse_ui::{
    cluster_model::{ClusterModel, ClusterModelEvent},
    cluster_tab::ClusterTab,
    forward_dialog::{ForwardDialog, ForwardField},
    forwards::SharedForwards,
    health::{containers_text, issues_text, squares, state_text, termination_text},
    identity::{ClusterKey, IdentityStore},
    preferences::Preferences,
    resource_browser::{ResourceBrowser, header_width, value_width},
    runtime::{ClusterState, ClusterStatus},
    services::SharedServices,
    settings_tab,
    shell_state::{SharedShellState, ShellState},
    status::Tone,
    workspace::Workspace,
};
use serde_json::{Value, json};
use support::*;
use tokio::sync::{mpsc, watch};

const CONTEXT: &str = "test";
const TEN_THOUSAND: usize = 10_000;

fn key() -> ClusterKey {
    ClusterKey::new(CONTEXT, Some("https://test.example"))
}

fn state(status: ClusterStatus) -> Arc<ClusterState> {
    Arc::new(ClusterState {
        version: 1,
        clusters: vec![status],
        errors: vec![],
    })
}

struct Harness<'a> {
    workspace: Entity<Workspace>,
    shell: Entity<ShellState>,
    model: Entity<ClusterModel>,
    state: watch::Sender<Arc<ClusterState>>,
    cx: &'a mut VisualTestContext,
}

fn harness(
    cx: &mut TestAppContext,
    services: Arc<FakeServices>,
    resources: Vec<ResourceKind>,
    protected: bool,
) -> Harness<'_> {
    cx.executor().allow_parking();
    let (state, receiver) = watch::channel(state(connected(CONTEXT, resources)));
    let (commands, _) = mpsc::unbounded_channel();
    let mut identities = IdentityStore::default();
    identities.update(key(), |settings| settings.protected = protected);
    let (model, shell) = cx.update(|cx| {
        gpui_kit::init(cx);
        // Dialogs close at once, with no exit animation to wait for.
        cx.set_reduce_motion(true);
        cx.set_global(SharedServices(services));
        let model = cx.new(|cx| ClusterModel::new(receiver, commands, identities, cx));
        let shell = cx.new(|cx| {
            let mut shell = ShellState::default();
            shell.select(key(), cx);
            shell
        });
        cx.set_global(SharedShellState(shell.clone()));
        settings_tab::init(Preferences::default(), None, cx);
        (model, shell)
    });
    let shared = model.clone();
    // The real window root, which is what shows dialogs.
    let opening = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(shared, None, window, cx))
        })
    });
    let (window, workspace) = cx.foreground_executor().block_test(opening).unwrap();
    let cx = VisualTestContext::from_window(window, cx).into_mut();
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(1600.), gpui_kit::px(1000.)));
    cx.run_until_parked();
    let mut harness = Harness {
        workspace,
        shell,
        model,
        state,
        cx,
    };
    if harness.exists("group-Other resources".into()) {
        harness.click("group-Other resources".into());
    }
    harness
}

impl Harness<'_> {
    fn show(&mut self, kind: &ResourceKind) {
        let kind = kind.clone();
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.show_kind(key(), kind, false, window, cx);
            });
        });
        self.cx.run_until_parked();
    }

    fn open_kind(&mut self, kind: &ResourceKind) {
        self.show(kind);
        self.wait_for_rows(0);
    }

    fn tab(&mut self) -> Entity<ClusterTab> {
        let shell = self.shell.clone();
        self.cx.update(|_, cx| {
            let shell = shell.read(cx);
            shell.tab(shell.active().expect("an active tab")).unwrap()
        })
    }

    fn browser(&mut self) -> Entity<ResourceBrowser> {
        let tab = self.tab();
        self.cx
            .update(|_, cx| tab.read(cx).browser().expect("a browser").clone())
    }

    /// Runs until the view has synced with exactly `rows` rows, or at least one
    /// row for `0`, and the table has them.
    fn wait_for_rows(&mut self, rows: usize) {
        let browser = self.browser();
        wait_until(self.cx, "the rows", |cx| {
            cx.update(|_, cx| {
                let browser = browser.read(cx);
                let snapshot = browser.snapshot();
                snapshot.synced
                    && if rows == 0 {
                        !snapshot.rows.is_empty()
                    } else {
                        snapshot.rows.len() == rows
                    }
            })
        });
    }

    fn update_browser(
        &mut self,
        change: impl FnOnce(&mut ResourceBrowser, &mut gpui_kit::Context<ResourceBrowser>),
    ) {
        let browser = self.browser();
        self.cx.update(|_, cx| browser.update(cx, change));
    }

    /// The first `rows` rows as the table shows them.
    fn cells(&mut self, rows: usize) -> (Vec<String>, Vec<Vec<String>>) {
        let browser = self.browser();
        let (headers, rows) = self
            .cx
            .update(|_, cx| browser.read(cx).table().read(cx).dump_range(0..rows, cx));
        // The checkbox column is first and the actions last, and neither has text.
        let data = |cells: Vec<String>| cells[1..cells.len() - 1].to_vec();
        (data(headers), rows.into_iter().map(data).collect())
    }

    fn click(&mut self, id: String) {
        self.cx
            .update(|window, cx| window.click(SharedString::from(id), cx));
        self.cx.run_until_parked();
    }

    fn exists(&mut self, id: String) -> bool {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(SharedString::from(id)).is_some()
        })
    }

    fn detail(&mut self) -> Option<Entity<kubepulse_ui::detail::DetailView>> {
        let tab = self.tab();
        self.cx.update(|_, cx| tab.read(cx).detail().cloned())
    }

    fn open_object(&mut self, target: ObjectTarget) {
        self.show(&target.kind);
        let tab = self.tab();
        self.cx.update(|window, cx| {
            tab.update(cx, |tab, cx| tab.open_object(target, window, cx));
        });
        self.wait_for_detail();
    }

    fn wait_for_detail(&mut self) {
        let detail = self.detail().expect("a detail view");
        wait_until(self.cx, "the object", |cx| {
            cx.update(|_, cx| detail.read(cx).object().is_some())
        });
        self.cx.update(|window, cx| window.render_frame(cx));
    }
}

fn contributed(columns: Vec<ColumnContribution>) -> ContributionSet {
    ContributionSet {
        version: 1,
        extensions: vec![(
            "e".to_owned(),
            Contributions {
                columns,
                ..Default::default()
            },
        )],
        ..ContributionSet::default()
    }
}

fn path_column(id: &str, title: &str, path: &str) -> ColumnContribution {
    ColumnContribution {
        id: id.into(),
        title: title.into(),
        kind: KindRef::new("", "Pod"),
        source: ColumnSource::Path { path: path.into() },
    }
}

fn computed_column() -> ColumnContribution {
    ColumnContribution {
        id: "risk".into(),
        title: "Risk".into(),
        kind: KindRef::new("", "Pod"),
        source: ColumnSource::Computed,
    }
}

fn pod_column(id: &str, title: &str, source: ColumnSource) -> ColumnContribution {
    ColumnContribution {
        id: id.into(),
        title: title.into(),
        kind: KindRef::new("", "Pod"),
        source,
    }
}

fn pod_columns() -> Vec<ColumnContribution> {
    vec![
        status_column(&[".status.phase"]),
        pod_column("containers", "Containers", ColumnSource::PodContainers),
        pod_column("restarts", "Restarts", ColumnSource::PodRestarts),
        path_column("node", "Node", ".spec.nodeName"),
    ]
}

fn ten_thousand_pods<'a>(
    cx: &'a mut TestAppContext,
    columns: Vec<ColumnContribution>,
) -> Harness<'a> {
    let source = Arc::new(SyntheticCluster::new(TEN_THOUSAND, None));
    let services = Arc::new(FakeServices::new(source, contributed(columns)));
    let mut harness = harness(cx, services, vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(TEN_THOUSAND);
    harness
}

// The resource table

#[gpui_kit::test]
fn the_table_shows_declared_columns_at_ten_thousand_rows(cx: &mut TestAppContext) {
    let mut harness = ten_thousand_pods(cx, pod_columns());

    let (headers, rows) = harness.cells(2);

    assert_eq!(
        headers,
        [
            "Name",
            "Namespace",
            "Status",
            "Containers",
            "Restarts",
            "Node",
            "Created"
        ]
    );
    let expected = pod(0, 0);
    let first = rows.iter().find(|row| row[0] == expected.name);
    let row = first.cloned().unwrap_or_else(|| {
        let all = harness.cells(TEN_THOUSAND).1;
        all.into_iter()
            .find(|row| row[0] == expected.name)
            .expect("pod 0 is listed")
    });
    assert_eq!(row[1], "team-00");
    assert_eq!(row[2], "Running");
    assert_eq!(row[3], "2/2");
    assert_eq!(row[4], "0");
    assert!(row[5].starts_with("ip-10-0-"), "{}", row[5]);
    assert!(row[6].starts_with("2026-"), "{}", row[6]);
    assert!(harness.exists("resource-summary".into()));
}

#[gpui_kit::test]
fn selecting_namespaces_shows_only_those_namespaces(cx: &mut TestAppContext) {
    let mut harness = ten_thousand_pods(cx, pod_columns());

    harness.select_namespaces(&["team-01", "team-02"]);
    harness.wait_for_rows(500);

    let (_, rows) = harness.cells(500);
    assert!(
        rows.iter()
            .all(|row| row[1] == "team-01" || row[1] == "team-02")
    );
    assert_eq!(rows.iter().filter(|row| row[1] == "team-01").count(), 250);
}

#[gpui_kit::test]
fn filtering_by_text_keeps_matches_and_updates_the_count(cx: &mut TestAppContext) {
    let mut harness = ten_thousand_pods(cx, pod_columns());

    let name = pod(1234, 0).name;
    harness.update_browser(|browser, cx| browser.set_filter(&name, cx));
    harness.wait_for_rows(1);

    assert_eq!(harness.cells(1).1[0][0], name);
    let browser = harness.browser();
    let (shown, total) = harness.cx.update(|_, cx| {
        let snapshot = browser.read(cx).snapshot().clone();
        (snapshot.rows.len(), snapshot.total)
    });
    assert_eq!((shown, total), (1, TEN_THOUSAND));
}

#[gpui_kit::test]
fn a_new_tab_has_no_filter_label_selector_or_sort(cx: &mut TestAppContext) {
    let mut harness = ten_thousand_pods(cx, pod_columns());
    let first = harness.cells(1).1[0][0].clone();
    harness.update_browser(|browser, cx| {
        browser.set_filter(&pod(1234, 0).name, cx);
        browser.set_labels("tier=none", cx);
        browser.set_sort(Some((SortKey::Name, SortDirection::Descending)), cx);
    });

    let tab = harness.tab().entity_id();
    let shell = harness.shell.clone();
    harness
        .cx
        .update(|_, cx| shell.update(cx, |shell, cx| shell.request_close(tab, cx)));
    harness.cx.run_until_parked();
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(TEN_THOUSAND);

    assert_eq!(harness.cells(1).1[0][0], first);
}

#[gpui_kit::test]
fn filtering_by_label_keeps_matches_and_an_unfinished_selector_is_reported(
    cx: &mut TestAppContext,
) {
    let mut harness = ten_thousand_pods(cx, pod_columns());

    harness
        .update_browser(|browser, cx| browser.set_labels("app.kubernetes.io/part-of=team-03", cx));
    harness.wait_for_rows(250);

    harness.update_browser(|browser, cx| browser.set_labels("tier in (", cx));
    assert!(harness.exists("label-error".into()));
    // The last valid selector stays until the new one parses.
    harness.wait_for_rows(250);

    harness.update_browser(|browser, cx| browser.set_labels("", cx));
    harness.wait_for_rows(TEN_THOUSAND);
    assert!(!harness.exists("label-error".into()));
}

#[gpui_kit::test]
fn sorting_orders_ten_thousand_rows_and_can_be_cleared(cx: &mut TestAppContext) {
    let mut harness = ten_thousand_pods(cx, pod_columns());

    harness.update_browser(|browser, cx| {
        browser.set_sort(Some((SortKey::Name, SortDirection::Descending)), cx);
    });
    let browser = harness.browser();
    wait_until(harness.cx, "the sorted rows", |cx| {
        cx.update(|_, cx| {
            let rows = &browser.read(cx).snapshot().rows;
            rows.windows(2).all(|pair| pair[0].name >= pair[1].name)
        })
    });

    harness.update_browser(|browser, cx| browser.set_sort(None, cx));
    wait_until(harness.cx, "the original order", |cx| {
        cx.update(|_, cx| {
            let rows = &browser.read(cx).snapshot().rows;
            !rows.windows(2).all(|pair| pair[0].name >= pair[1].name)
        })
    });
}

#[gpui_kit::test]
fn a_header_click_reaches_the_view(cx: &mut TestAppContext) {
    let mut harness = ten_thousand_pods(cx, pod_columns());

    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.click(("icon-sort", 1usize), cx);
    });
    let browser = harness.browser();
    wait_until(harness.cx, "the sorted rows", |cx| {
        cx.update(|_, cx| {
            let rows = &browser.read(cx).snapshot().rows;
            rows.windows(2).all(|pair| pair[0].name >= pair[1].name)
                || rows.windows(2).all(|pair| pair[0].name <= pair[1].name)
        })
    });
}

// Stable selection

/// Ten thousand pods sorted by name, with a source for live changes.
fn selectable(cx: &mut TestAppContext) -> (Harness<'_>, Arc<ScriptedSource>) {
    let objects = (0..TEN_THOUSAND).map(|index| pod(index, 0)).collect();
    let source = Arc::new(ScriptedSource::default().with("Pod", objects));
    let services = Arc::new(FakeServices::new(
        source.clone() as Arc<dyn WatchSource>,
        contributed(pod_columns()),
    ));
    add_openable_pods(&services);
    let mut harness = harness(cx, services, vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(TEN_THOUSAND);
    harness.update_browser(|browser, cx| {
        browser.set_sort(Some((SortKey::Name, SortDirection::Ascending)), cx);
    });
    let browser = harness.browser();
    wait_until(harness.cx, "the sorted rows", |cx| {
        cx.update(|_, cx| {
            let rows = &browser.read(cx).snapshot().rows;
            rows.windows(2).all(|pair| pair[0].name <= pair[1].name)
        })
    });
    (harness, source)
}

fn add_openable_pods(services: &FakeServices) {
    for index in 0..TEN_THOUSAND {
        let object = pod(index, 0);
        services.add_object(
            &pod_kind(),
            object.namespace.as_deref(),
            json!({"metadata": {"name": object.name, "uid": object.key}}),
        );
    }
}

#[gpui_kit::test]
fn the_selection_follows_its_object_as_rows_arrive_above_it(cx: &mut TestAppContext) {
    let (mut harness, source) = selectable(cx);
    harness.cx.update(|window, cx| window.render_frame(cx));

    harness.click_at(cell(3, 1));
    let browser = harness.browser();
    let selected = harness
        .cx
        .update(|_, cx| browser.read(cx).selected().cloned())
        .expect("the click selects a row");
    let opened = harness.detail().expect("selecting opens the object");

    let mut first = pod(0, 0);
    first.key = "uid-new".into();
    first.name = "aaa-first".into();
    source.send(WatchEvent::Applied(first));
    harness.wait_for_rows(TEN_THOUSAND + 1);

    let table_row = harness.cx.update(|_, cx| {
        let browser = browser.read(cx);
        let rows = &browser.snapshot().rows;
        let expected = rows.iter().position(|row| row.key == selected);
        (browser.table().read(cx).selected_row(), expected)
    });
    assert_eq!(table_row.0, table_row.1);
    assert_eq!(table_row.1, Some(4));
    assert_eq!(
        harness
            .cx
            .update(|_, cx| browser.read(cx).selected().cloned()),
        Some(selected),
    );
    // A row moving is not the user opening it again.
    assert_eq!(harness.detail(), Some(opened));
}

#[gpui_kit::test]
fn the_selection_survives_scrolling_away_while_rows_change(cx: &mut TestAppContext) {
    let (mut harness, source) = selectable(cx);
    harness.cx.update(|window, cx| window.render_frame(cx));

    harness.click_at(cell(3, 1));
    let browser = harness.browser();
    let selected = harness
        .cx
        .update(|_, cx| browser.read(cx).selected().cloned())
        .expect("the click selects a row");

    harness.cx.update(|window, cx| {
        browser.update(cx, |browser, cx| {
            browser
                .table()
                .update(cx, |table, cx| table.scroll_to_row(5_000, cx));
        });
        window.render_frame(cx);
    });
    harness.cx.update(|window, cx| window.render_frame(cx));
    harness.cx.run_until_parked();

    let mut first = pod(0, 0);
    first.key = "uid-new".into();
    first.name = "aaa-first".into();
    source.send(WatchEvent::Applied(first));
    harness.wait_for_rows(TEN_THOUSAND + 1);

    assert_eq!(
        harness
            .cx
            .update(|_, cx| browser.read(cx).selected().cloned()),
        Some(selected.clone()),
    );
    assert_eq!(selected_row(&browser, &mut harness), None);

    // Coming back shows it again, with no new change from the cluster.
    harness.cx.update(|window, cx| {
        browser.update(cx, |browser, cx| {
            browser
                .table()
                .update(cx, |table, cx| table.scroll_to_row(4, cx));
        });
        window.render_frame(cx);
    });
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.render_frame(cx));
    harness.cx.run_until_parked();

    assert_eq!(selected_row(&browser, &mut harness), Some(4));
}

fn selected_row(browser: &Entity<ResourceBrowser>, harness: &mut Harness<'_>) -> Option<usize> {
    harness
        .cx
        .update(|_, cx| browser.read(cx).table().read(cx).selected_row())
}

// Custom resources

fn widget_kind() -> ResourceKind {
    let mut kind = kind("example.com", "Widget", "widgets", true);
    kind.printer_columns = vec![
        PrinterColumn {
            name: "Size".into(),
            path: ".spec.size".into(),
        },
        PrinterColumn {
            name: "Age".into(),
            path: ".metadata.creationTimestamp".into(),
        },
    ];
    kind
}

#[gpui_kit::test]
fn a_custom_resource_shows_its_declared_columns(cx: &mut TestAppContext) {
    let widget = raw("big", Some("ns"), json!({"spec": {"size": 7}}));
    let source = Arc::new(ScriptedSource::default().with("Widget", vec![widget]));
    let services = Arc::new(FakeServices::new(source, ContributionSet::default()));
    let mut harness = harness(cx, services, vec![widget_kind()], false);

    assert!(harness.exists("kind-widgets.example.com".into()));
    harness.click("kind-widgets.example.com".into());
    harness.wait_for_rows(1);

    let (headers, rows) = harness.cells(1);
    assert_eq!(headers, ["Name", "Namespace", "Size", "Created"]);
    assert_eq!(rows[0][..3], ["big", "ns", "7"]);
}

#[gpui_kit::test]
fn columns_that_arrive_late_join_an_open_table(cx: &mut TestAppContext) {
    let widgets = [("big", "2026-01-01"), ("small", "2026-01-02")].map(|(name, day)| {
        let data = json!({
            "metadata": {"creationTimestamp": format!("{day}T00:00:00Z")},
            "spec": {"size": 7},
        });
        raw(name, Some("ns"), data)
    });
    let source = Arc::new(ScriptedSource::default().with("Widget", widgets.to_vec()));
    let services = Arc::new(FakeServices::new(source, ContributionSet::default()));
    let plain = kind("example.com", "Widget", "widgets", true);
    let mut harness = harness(cx, services, vec![plain.clone()], false);
    harness.open_kind(&plain);
    harness.wait_for_rows(2);
    assert_eq!(harness.cells(1).0, ["Name", "Namespace", "Created"]);

    // Newest first. Created moves when Size arrives before it.
    let created = (SortKey::Column(0), SortDirection::Descending);
    harness.update_browser(|browser, cx| {
        browser.set_filter("big", cx);
        browser.set_sort(Some(created), cx);
    });
    harness.wait_for_rows(1);
    let browser = harness.browser();
    harness.check(0);

    let status = connected(CONTEXT, vec![widget_kind()]);
    harness.state.send_replace(state(status));
    wait_until(harness.cx, "the new column", |cx| {
        cx.update(|_, cx| {
            let table = browser.read(cx).table().read(cx);
            table.dump_range(0..1, cx).0.contains(&"Size".to_owned())
        })
    });
    harness.wait_for_rows(1);

    let (headers, rows) = harness.cells(1);
    assert_eq!(headers, ["Name", "Namespace", "Size", "Created"]);
    assert_eq!(rows[0][..3], ["big", "ns", "7"]);
    assert_eq!(harness.checked(), ["big"]);

    harness.update_browser(|browser, cx| browser.set_filter("", cx));
    harness.wait_for_rows(2);
    let shown: Vec<_> = harness
        .cells(2)
        .1
        .into_iter()
        .map(|row| row[0].clone())
        .collect();
    assert_eq!(shown, ["small", "big"]);
}

#[gpui_kit::test]
fn a_definition_installed_while_connected_joins_the_navigation(cx: &mut TestAppContext) {
    let services = Arc::new(FakeServices::idle());
    let mut harness = harness(cx, services, vec![pod_kind()], false);
    assert!(harness.exists("kind-pods".into()));
    assert!(!harness.exists("kind-widgets.example.com".into()));

    let status = connected(CONTEXT, vec![pod_kind(), widget_kind()]);
    harness.state.send_replace(state(status));
    let model = harness.model.clone();
    wait_until(harness.cx, "the new kind", |cx| {
        cx.update(|_, cx| model.read(cx).status(CONTEXT).unwrap().resources.len() == 2)
    });

    assert!(harness.exists("kind-widgets.example.com".into()));
}

#[gpui_kit::test]
fn the_same_plural_in_two_groups_gets_two_entries(cx: &mut TestAppContext) {
    let services = Arc::new(FakeServices::idle());
    let core = kind("", "Event", "events", true);
    let other = kind("events.k8s.io", "Event", "events", true);
    let mut harness = harness(cx, services, vec![core, other], false);

    assert!(harness.exists("kind-events".into()));
    assert!(harness.exists("kind-events.events.k8s.io".into()));
}

// Computed columns

fn visible_targets(services: &FakeServices) -> Vec<usize> {
    services
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, request)| match request {
            ExtensionRequest::ComputeColumn { targets, .. } => Some(targets.len()),
            _ => None,
        })
        .collect()
}

#[gpui_kit::test]
fn a_slow_extension_never_delays_frames_or_scrolling(cx: &mut TestAppContext) {
    let source = Arc::new(SyntheticCluster::new(TEN_THOUSAND, None));
    let services = Arc::new(FakeServices::new(
        source,
        contributed(vec![computed_column()]),
    ));
    services.stall_extensions();
    let mut harness = harness(cx, services.clone(), vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(TEN_THOUSAND);
    harness.cx.update(|window, cx| window.render_frame(cx));
    harness.cx.run_until_parked();

    let requested = visible_targets(&services);
    assert!(!requested.is_empty(), "visible rows are requested");
    let total: usize = requested.iter().sum();
    assert!(total < 100, "only visible rows are requested: {total}");
    let (_, rows) = harness.cells(1);
    assert_eq!(rows[0].last().unwrap(), "…");

    // The extension has not answered, and every frame still finishes.
    let browser = harness.browser();
    for step in 1..=50 {
        let frame = std::time::Instant::now();
        harness.cx.update(|window, cx| {
            browser.update(cx, |browser, cx| {
                browser
                    .table()
                    .update(cx, |table, cx| table.scroll_to_row(step * 150, cx));
            });
            window.render_frame(cx);
        });
        harness.cx.run_until_parked();
        assert!(
            frame.elapsed() < Duration::from_millis(500),
            "a frame took {:?}",
            frame.elapsed()
        );
    }
    let during = visible_targets(&services).iter().sum::<usize>();
    assert!(
        during < 3_000,
        "scrolling asks for far less than the table: {during}"
    );
}

#[gpui_kit::test]
fn computed_cells_fill_in_when_the_extension_answers(cx: &mut TestAppContext) {
    let source = Arc::new(SyntheticCluster::new(100, None));
    let services = Arc::new(FakeServices::new(
        source,
        contributed(vec![computed_column()]),
    ));
    services.stall_extensions();
    let mut harness = harness(cx, services.clone(), vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(100);
    harness.cx.update(|window, cx| window.render_frame(cx));
    harness.cx.run_until_parked();
    assert_eq!(harness.cells(1).1[0].last().unwrap(), "…");

    services.release_extensions();
    let browser = harness.browser();
    wait_until(harness.cx, "the computed cell", |cx| {
        cx.update(|_, cx| {
            let table = browser.read(cx).table().read(cx);
            table.dump_range(0..1, cx).1[0]
                .iter()
                .nth_back(1)
                .unwrap()
                .starts_with("computed ")
        })
    });
}

// Object details

fn deployment_kind() -> ResourceKind {
    kind("apps", "Deployment", "deployments", true)
}

fn replica_set_kind() -> ResourceKind {
    kind("apps", "ReplicaSet", "replicasets", true)
}

fn owned(name: &str, owner: Option<(&str, &str, &str)>) -> Value {
    let owners: Vec<Value> = owner
        .map(|(api, kind, name)| {
            json!({"apiVersion": api, "kind": kind, "name": name, "uid": format!("uid-{name}")})
        })
        .into_iter()
        .collect();
    json!({
        "metadata": {
            "name": name,
            "namespace": "shop",
            "uid": format!("uid-{name}"),
            "creationTimestamp": "2026-01-01T00:00:00Z",
            "labels": {"app": "web"},
            "ownerReferences": owners,
        },
        "status": {"phase": "Running", "conditions": [{"type": "Ready", "status": "True"}]},
    })
}

fn target(kind: ResourceKind, namespace: Option<&str>, name: &str) -> ObjectTarget {
    ObjectTarget {
        kind,
        namespace: namespace.map(str::to_owned),
        name: name.to_owned(),
    }
}

fn deployment_pod(cx: &mut TestAppContext) -> Harness<'_> {
    let row = raw("web-abc-1", Some("shop"), json!({}));
    let source = Arc::new(ScriptedSource::default().with("Pod", vec![row]));
    let services = Arc::new(FakeServices::new(source, ContributionSet::default()));
    services.add_object(
        &pod_kind(),
        Some("shop"),
        owned("web-abc-1", Some(("apps/v1", "ReplicaSet", "web-abc"))),
    );
    services.add_object(
        &replica_set_kind(),
        Some("shop"),
        owned("web-abc", Some(("apps/v1", "Deployment", "web"))),
    );
    services.add_object(&deployment_kind(), Some("shop"), owned("web", None));
    *services.events.lock().unwrap() = vec![EventRecord {
        kind: "Warning".into(),
        reason: "BackOff".into(),
        message: "restarting".into(),
        count: 3,
        last_seen: None,
    }];
    harness(
        cx,
        services,
        vec![pod_kind(), replica_set_kind(), deployment_kind()],
        false,
    )
}

#[gpui_kit::test]
fn opening_a_deployment_owned_pod_shows_its_details_and_events(cx: &mut TestAppContext) {
    let mut harness = deployment_pod(cx);
    harness.click("kind-pods".into());
    harness.wait_for_rows(1);
    harness.cx.update(|window, cx| window.render_frame(cx));

    harness.click_at(cell(0, 1));
    harness.wait_for_detail();

    let detail = harness.detail().unwrap();
    wait_until(harness.cx, "the events", |cx| {
        cx.update(|_, cx| !detail.read(cx).events().is_empty())
    });
    let (name, reason) = harness.cx.update(|_, cx| {
        let detail = detail.read(cx);
        (
            detail.target().name.clone(),
            detail.events()[0].reason.clone(),
        )
    });
    assert_eq!((name.as_str(), reason.as_str()), ("web-abc-1", "BackOff"));
    assert!(harness.exists("detail-events".into()));
}

#[gpui_kit::test]
fn owner_references_lead_from_a_pod_to_its_deployment(cx: &mut TestAppContext) {
    let mut harness = deployment_pod(cx);
    harness.open_object(target(pod_kind(), Some("shop"), "web-abc-1"));

    harness.click("owner-web-abc".into());
    harness.wait_for_detail();
    let detail = harness.detail().unwrap();
    let opened = harness.cx.update(|_, cx| detail.read(cx).target().clone());
    assert_eq!(opened, target(replica_set_kind(), Some("shop"), "web-abc"));

    harness.click("owner-web".into());
    harness.wait_for_detail();
    let detail = harness.detail().unwrap();
    let opened = harness.cx.update(|_, cx| detail.read(cx).target().clone());
    assert_eq!(opened, target(deployment_kind(), Some("shop"), "web"));
}

#[gpui_kit::test]
fn an_owner_of_a_kind_the_cluster_does_not_serve_is_named_but_not_a_link(cx: &mut TestAppContext) {
    let services = Arc::new(FakeServices::idle());
    services.add_object(
        &pod_kind(),
        Some("shop"),
        owned("p", Some(("example.com/v1", "Widget", "w"))),
    );
    let mut harness = harness(cx, services, vec![pod_kind()], false);

    harness.open_object(target(pod_kind(), Some("shop"), "p"));

    assert!(!harness.exists("owner-w".into()));
}

#[gpui_kit::test]
fn a_detail_tab_form_reaches_its_extension(cx: &mut TestAppContext) {
    let contributions = ContributionSet {
        version: 1,
        extensions: vec![(
            "e".to_owned(),
            Contributions {
                detail_tabs: vec![DetailTabContribution {
                    id: "scale".into(),
                    title: "Scale".into(),
                    kind: KindRef::new("", "Pod"),
                }],
                ..Default::default()
            },
        )],
        ..ContributionSet::default()
    };
    let source = Arc::new(ScriptedSource::default());
    let services = Arc::new(FakeServices::new(source, contributions));
    services.add_object(&pod_kind(), Some("shop"), owned("p", None));
    *services.tab_ui.lock().unwrap() = Some(UiNode::Form {
        id: "f".into(),
        submit_label: "Go".into(),
        fields: vec![FormField {
            id: "replicas".into(),
            label: "Replicas".into(),
            kind: FormFieldKind::Text { value: "3".into() },
        }],
    });
    let mut harness = harness(cx, services.clone(), vec![pod_kind()], false);
    harness.open_object(target(pod_kind(), Some("shop"), "p"));

    harness.click("detail-tab-scale".into());
    let detail = harness.detail().unwrap();
    wait_until(harness.cx, "the tab", |cx| {
        cx.update(|_, cx| detail.read(cx).extension_tab().is_some())
    });
    harness.click("submit-f".into());

    let requests = services.requests.lock().unwrap();
    let values = BTreeMap::from([("replicas".to_owned(), "3".to_owned())]);
    assert_eq!(
        requests[1],
        (
            "e".to_owned(),
            ExtensionRequest::SubmitForm {
                form: "f".into(),
                values
            }
        )
    );
}

// Secrets

fn secret_kind() -> ResourceKind {
    kind("", "Secret", "secrets", true)
}

fn secret_harness(cx: &mut TestAppContext) -> Harness<'_> {
    let services = Arc::new(FakeServices::idle());
    let object = json!({
        "metadata": {"name": "db", "namespace": "shop", "uid": "uid-db"},
        // "hunter2" and bytes that are not text.
        "data": {"password": "aHVudGVyMg==", "blob": "/w=="},
    });
    services.add_object(&secret_kind(), Some("shop"), object);
    let mut harness = harness(cx, services, vec![secret_kind()], false);
    harness.open_object(target(secret_kind(), Some("shop"), "db"));
    harness
}

fn secret_text(harness: &mut Harness<'_>, key: &str) -> String {
    let detail = harness.detail().unwrap();
    harness
        .cx
        .update(|_, cx| detail.read(cx).secret_text(key))
        .expect("the key is listed")
}

#[gpui_kit::test]
fn secret_keys_are_listed_and_values_stay_hidden(cx: &mut TestAppContext) {
    let mut harness = secret_harness(cx);

    assert!(harness.exists("secret-value-password".into()));
    assert!(harness.exists("secret-value-blob".into()));
    assert_eq!(secret_text(&mut harness, "password"), "••••••");
    assert_eq!(secret_text(&mut harness, "blob"), "••••••");
}

#[gpui_kit::test]
fn revealing_shows_one_value_and_hiding_covers_it_again(cx: &mut TestAppContext) {
    let mut harness = secret_harness(cx);

    harness.click("reveal-password".into());
    assert_eq!(secret_text(&mut harness, "password"), "hunter2");
    assert_eq!(secret_text(&mut harness, "blob"), "••••••");

    harness.click("reveal-blob".into());
    assert_eq!(secret_text(&mut harness, "blob"), "(binary value)");

    harness.click("reveal-password".into());
    assert_eq!(secret_text(&mut harness, "password"), "••••••");
}

// Deletion

fn deletable(cx: &mut TestAppContext, protected: bool) -> (Harness<'_>, Arc<FakeServices>) {
    let services = Arc::new(FakeServices::idle());
    services.add_object(&pod_kind(), Some("shop"), owned("web", None));
    let resources = vec![pod_kind(), secret_kind()];
    let mut harness = harness(cx, services.clone(), resources, protected);
    harness.open_object(target(pod_kind(), Some("shop"), "web"));
    harness.click("delete-object".into());
    (harness, services)
}

fn deletions(services: &FakeServices) -> Vec<ObjectTarget> {
    services.deleted.lock().unwrap().clone()
}

/// The id the kit gives a body cell.
fn cell(row: u64, column: u64) -> ElementId {
    ("table-cell", row << 32 | column).into()
}

fn dialog_open(harness: &mut Harness<'_>) -> bool {
    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.has_active_dialog(cx)
    })
}

fn type_name(harness: &mut Harness<'_>, text: &str) {
    let tab = harness.tab();
    harness.cx.update(|_, cx| {
        let dialog = tab.read(cx).object_dialog().expect("an open dialog");
        dialog.update(cx, |dialog, cx| dialog.type_name(text, cx));
    });
    harness.cx.run_until_parked();
}

#[gpui_kit::test]
fn nothing_is_deleted_until_the_user_confirms(cx: &mut TestAppContext) {
    let (mut harness, services) = deletable(cx, false);

    assert!(dialog_open(&mut harness));
    assert!(harness.exists("object-confirmation".into()));
    assert!(deletions(&services).is_empty());

    harness.click("object-confirm".into());

    assert_eq!(
        deletions(&services),
        [target(pod_kind(), Some("shop"), "web")]
    );
    assert!(!dialog_open(&mut harness));
    assert!(harness.detail().is_none(), "the deleted object closes");
}

#[gpui_kit::test]
fn cancelling_deletes_nothing(cx: &mut TestAppContext) {
    let (mut harness, services) = deletable(cx, false);

    harness.click("object-cancel".into());

    assert!(!dialog_open(&mut harness));
    assert!(deletions(&services).is_empty());
    assert!(harness.detail().is_some());
}

#[gpui_kit::test]
fn escape_closes_the_dialog_and_enter_never_deletes(cx: &mut TestAppContext) {
    let (mut harness, services) = deletable(cx, false);

    harness.cx.update(|window, cx| window.press("enter", cx));
    harness.cx.run_until_parked();
    assert!(dialog_open(&mut harness));
    assert!(deletions(&services).is_empty());

    harness.cx.update(|window, cx| window.press("escape", cx));
    harness.cx.run_until_parked();
    assert!(!dialog_open(&mut harness));
    assert!(deletions(&services).is_empty());
}

#[gpui_kit::test]
fn replacing_the_preview_clears_its_filter_and_detail(cx: &mut TestAppContext) {
    let services = Arc::new(FakeServices::new(
        Arc::new(
            ScriptedSource::default()
                .with("Pod", vec![raw("web", Some("shop"), json!({}))])
                .with("Widget", vec![raw("big", Some("ns"), json!({}))]),
        ),
        ContributionSet::default(),
    ));
    services.add_object(&pod_kind(), Some("shop"), owned("web", None));
    let mut harness = harness(cx, services, vec![pod_kind(), widget_kind()], false);
    harness.open_kind(&pod_kind());
    harness.update_browser(|browser, cx| browser.set_filter("web", cx));
    harness.open_object(target(pod_kind(), Some("shop"), "web"));
    assert!(harness.detail().is_some());

    // A kept filter of "web" would hide the widget, and this would time out.
    harness.open_kind(&widget_kind());

    assert!(harness.detail().is_none());
}

#[gpui_kit::test]
fn the_dialog_blocks_the_rest_of_the_window(cx: &mut TestAppContext) {
    let (mut harness, _) = deletable(cx, false);

    harness.click("kind-secrets".into());

    assert!(
        dialog_open(&mut harness),
        "clicking outside does not close it"
    );
    let shell = harness.shell.clone();
    let kind = harness.cx.update(|_, cx| {
        let tab = shell.read(cx).active_tab().cloned();
        tab.and_then(|tab| tab.kind).unwrap().kind
    });
    assert_eq!(kind, "Pod", "the click does not reach what is behind it");
}

#[gpui_kit::test]
fn a_refused_delete_stays_open_and_says_why(cx: &mut TestAppContext) {
    let (mut harness, services) = deletable(cx, false);
    *services.delete_failure.lock().unwrap() = Some("forbidden".into());

    harness.click("object-confirm".into());

    assert!(dialog_open(&mut harness));
    assert!(harness.exists("object-error".into()));
    assert!(harness.detail().is_some());
}

#[gpui_kit::test]
fn a_protected_cluster_requires_typing_the_name(cx: &mut TestAppContext) {
    let (mut harness, services) = deletable(cx, true);

    assert!(!harness.exists("object-confirm".into()));

    type_name(&mut harness, "wrong");
    assert!(!harness.exists("object-confirm".into()));

    type_name(&mut harness, "web");
    assert!(harness.exists("object-confirm".into()));
    assert!(deletions(&services).is_empty());

    harness.click("object-confirm".into());
    assert_eq!(deletions(&services).len(), 1);
}

#[gpui_kit::test]
fn closing_on_a_protected_cluster_forgets_the_typed_name(cx: &mut TestAppContext) {
    let (mut harness, _) = deletable(cx, true);
    type_name(&mut harness, "web");

    harness.cx.update(|window, cx| window.press("escape", cx));
    harness.cx.run_until_parked();
    harness.click("delete-object".into());

    assert!(dialog_open(&mut harness));
    assert!(!harness.exists("object-confirm".into()));
}

fn node_kind() -> ResourceKind {
    kind("", "Node", "nodes", false)
}

fn namespace_kind() -> ResourceKind {
    kind("", "Namespace", "namespaces", false)
}

fn other_key() -> ClusterKey {
    ClusterKey::new("other", Some("https://other.example"))
}

/// Pods in `prod` and `dev`, and an `idle` namespace that holds none.
fn namespaced_cluster(cx: &mut TestAppContext) -> (Harness<'_>, Arc<ScriptedSource>) {
    let source = Arc::new(
        ScriptedSource::default()
            .with(
                "Pod",
                vec![
                    raw("web", Some("prod"), json!({})),
                    raw("api", Some("dev"), json!({})),
                ],
            )
            .with(
                "Deployment",
                vec![
                    raw("web-deploy", Some("prod"), json!({})),
                    raw("api-deploy", Some("dev"), json!({})),
                ],
            )
            .with("Node", vec![raw("node-1", None, json!({}))])
            .with(
                "Namespace",
                ["prod", "dev", "idle"]
                    .map(|name| raw(name, None, json!({})))
                    .to_vec(),
            ),
    );
    let services = Arc::new(FakeServices::new(
        source.clone() as Arc<dyn WatchSource>,
        ContributionSet::default(),
    ));
    let resources = vec![pod_kind(), deployment_kind(), node_kind(), namespace_kind()];
    let mut harness = harness(cx, services, resources, false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(2);
    harness.wait_for_options(&["dev", "idle", "prod"]);
    (harness, source)
}

impl Harness<'_> {
    fn select_namespaces(&mut self, namespaces: &[&str]) {
        let selected = namespaces.iter().map(|name| (*name).to_owned()).collect();
        self.update_browser(|browser, cx| browser.set_namespaces(selected, cx));
        self.cx.run_until_parked();
    }

    fn picker_values(&mut self) -> Vec<String> {
        let browser = self.browser();
        self.cx.update(|_, cx| {
            let browser = browser.read(cx);
            let picker = browser.namespace_picker().expect("a picker");
            picker.read(cx).selected_values()
        })
    }

    fn wait_for_options(&mut self, options: &[&str]) {
        let browser = self.browser();
        wait_until(self.cx, "the namespace options", |cx| {
            cx.update(|_, cx| browser.read(cx).namespace_options().iter().eq(options))
        });
    }

    fn row_names(&mut self, browser: &Entity<ResourceBrowser>) -> Vec<String> {
        self.cx.update(|_, cx| {
            let snapshot = browser.read(cx).snapshot().clone();
            snapshot
                .rows
                .iter()
                .map(|row| row.name.to_string())
                .collect()
        })
    }

    fn wait_for_names(&mut self, browser: &Entity<ResourceBrowser>, names: &[&str]) {
        wait_until(self.cx, "the selected rows", |cx| {
            cx.update(|_, cx| {
                let snapshot = browser.read(cx).snapshot();
                snapshot.synced
                    && snapshot
                        .rows
                        .iter()
                        .map(|row| &*row.name)
                        .eq(names.iter().copied())
            })
        });
    }

    fn set_query(&mut self, text: &str) {
        let browser = self.browser();
        let picker = self.cx.update(|_, cx| {
            browser
                .read(cx)
                .namespace_picker()
                .expect("a picker")
                .clone()
        });
        self.cx.update(|window, cx| {
            picker.update(cx, |picker, cx| picker.set_query(text, window, cx))
        });
        self.cx.run_until_parked();
    }

    fn search_text(&mut self) -> String {
        let browser = self.browser();
        self.cx.update(|_, cx| {
            let browser = browser.read(cx);
            let picker = browser.namespace_picker().expect("a picker");
            picker.read(cx).query(cx).to_string()
        })
    }
}

#[gpui_kit::test]
fn the_filter_button_in_a_row_selects_only_its_namespace(cx: &mut TestAppContext) {
    let (mut harness, _) = namespaced_cluster(cx);
    let browser = harness.browser();
    let row = harness
        .row_names(&browser)
        .iter()
        .position(|name| name == "web")
        .unwrap();

    harness.click_at(("row-filter-namespace", row));

    harness.wait_for_names(&browser, &["web"]);
    assert_eq!(harness.picker_values(), ["prod"]);
    let selected = harness
        .cx
        .update(|_, cx| browser.read(cx).selected().cloned());
    assert_eq!(selected, None, "the click does not open the object");
}

#[gpui_kit::test]
fn a_selection_belongs_to_one_cluster_and_outlives_the_connection(cx: &mut TestAppContext) {
    let (harness, _) = namespaced_cluster(cx);
    let model = harness.model.clone();
    let selected: std::collections::BTreeSet<String> = ["prod".to_owned()].into();
    let events = harness.cx.update(|_, cx| {
        let events = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = events.clone();
        cx.subscribe(&model, move |_, _: &ClusterModelEvent, _| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .detach();
        model.update(cx, |model, cx| {
            model.set_namespaces(key(), selected.clone(), cx);
            model.set_namespaces(key(), selected.clone(), cx);
        });
        events
    });
    harness.cx.run_until_parked();

    assert_eq!(events.load(std::sync::atomic::Ordering::SeqCst), 1);
    let (ours, other) = harness.cx.update(|_, cx| {
        let model = model.read(cx);
        (
            model.selected_namespaces(&key()),
            model.selected_namespaces(&other_key()),
        )
    });
    assert_eq!(ours, selected);
    assert!(other.is_empty());

    let mut disconnected = connected(CONTEXT, vec![]);
    disconnected.state = ConnectionState::Disconnected;
    harness.state.send_replace(state(disconnected));
    harness.cx.run_until_parked();
    let kept = harness
        .cx
        .update(|_, cx| model.read(cx).selected_namespaces(&key()));
    assert_eq!(kept, selected);
}

#[gpui_kit::test]
fn another_kind_opens_with_the_cluster_selection(cx: &mut TestAppContext) {
    let (mut harness, _) = namespaced_cluster(cx);
    harness.select_namespaces(&["prod"]);

    harness.show(&deployment_kind());
    let browser = harness.browser();
    wait_until(harness.cx, "the deployments", |cx| {
        cx.update(|_, cx| {
            let snapshot = browser.read(cx).snapshot();
            assert!(snapshot.rows.len() <= 1, "shown before it was filtered");
            snapshot.synced
        })
    });

    assert_eq!(harness.row_names(&browser), ["web-deploy"]);
    assert_eq!(harness.picker_values(), ["prod"]);
}

#[gpui_kit::test]
fn tabs_on_a_cluster_follow_one_selection(cx: &mut TestAppContext) {
    let (mut harness, _) = namespaced_cluster(cx);
    let (workspace, pods) = (harness.workspace.clone(), harness.browser());
    harness.cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.show_kind(key(), pod_kind(), true, window, cx);
            workspace.show_kind(key(), deployment_kind(), true, window, cx);
        });
    });
    harness.cx.run_until_parked();
    let deployments = harness.browser();
    assert_ne!(pods, deployments);
    harness.wait_for_names(&deployments, &["api-deploy", "web-deploy"]);

    harness.select_namespaces(&["dev"]);

    harness.wait_for_names(&deployments, &["api-deploy"]);
    harness.wait_for_names(&pods, &["api"]);
    let values = harness.cx.update(|_, cx| {
        let browser = pods.read(cx);
        let picker = browser.namespace_picker().expect("a picker");
        picker.read(cx).selected_values()
    });
    assert_eq!(values, ["dev"]);
}

#[gpui_kit::test]
fn another_clusters_selection_changes_nothing_here(cx: &mut TestAppContext) {
    let (mut harness, _) = namespaced_cluster(cx);
    let model = harness.model.clone();
    harness.cx.update(|_, cx| {
        model.update(cx, |model, cx| {
            model.set_namespaces(other_key(), ["prod".to_owned()].into(), cx);
        });
    });
    harness.cx.run_until_parked();

    assert_eq!(harness.browser_names(), ["api", "web"]);
    assert!(harness.picker_values().is_empty());
}

impl Harness<'_> {
    fn browser_names(&mut self) -> Vec<String> {
        let browser = self.browser();
        self.row_names(&browser)
    }
}

#[gpui_kit::test]
fn the_picker_selects_searches_and_clears(cx: &mut TestAppContext) {
    let (mut harness, _) = namespaced_cluster(cx);
    let browser = harness.browser();
    assert!(harness.exists("namespace-picker".into()));

    harness.click("namespace-picker".into());
    harness.set_query("pro");
    harness.cx.simulate_keystrokes("enter");
    harness.cx.run_until_parked();

    harness.wait_for_names(&browser, &["web"]);
    assert_eq!(harness.picker_values(), ["prod"]);
    assert_eq!(harness.search_text(), "pro", "a toggle keeps the search");

    let picker = harness.cx.update(|_, cx| {
        browser
            .read(cx)
            .namespace_picker()
            .expect("a picker")
            .clone()
    });
    harness
        .cx
        .update(|_, cx| picker.update(cx, |picker, cx| picker.clear_selection(cx)));
    harness.cx.run_until_parked();

    harness.wait_for_names(&browser, &["api", "web"]);
    assert!(harness.picker_values().is_empty());
}

#[gpui_kit::test]
fn an_empty_selection_shows_every_namespace(cx: &mut TestAppContext) {
    let (mut harness, _) = namespaced_cluster(cx);
    assert!(harness.picker_values().is_empty());
    let browser = harness.browser();
    harness.wait_for_names(&browser, &["api", "web"]);
}

#[gpui_kit::test]
fn a_namespaced_custom_kind_has_the_picker(cx: &mut TestAppContext) {
    let widget = raw("big", Some("ns"), json!({"spec": {"size": 7}}));
    let source = Arc::new(ScriptedSource::default().with("Widget", vec![widget]));
    let services = Arc::new(FakeServices::new(source, ContributionSet::default()));
    let mut harness = harness(cx, services, vec![widget_kind()], false);
    harness.open_kind(&widget_kind());
    assert!(harness.exists("namespace-picker".into()));
    harness.wait_for_options(&["ns"]);
}

#[gpui_kit::test]
fn cluster_scoped_kinds_ignore_the_selection(cx: &mut TestAppContext) {
    let (mut harness, _) = namespaced_cluster(cx);
    harness.select_namespaces(&["prod"]);

    harness.show(&node_kind());
    let nodes = harness.browser();
    harness.wait_for_names(&nodes, &["node-1"]);
    assert!(!harness.exists("namespace-picker".into()));

    harness.show(&pod_kind());
    let pods = harness.browser();
    harness.wait_for_names(&pods, &["web"]);
    assert_eq!(harness.picker_values(), ["prod"]);
}

#[gpui_kit::test]
fn namespaces_with_no_objects_of_the_kind_are_offered(cx: &mut TestAppContext) {
    let (mut harness, _) = namespaced_cluster(cx);
    harness.select_namespaces(&["idle"]);
    harness.wait_for_options(&["dev", "idle", "prod"]);
    let browser = harness.browser();
    harness.wait_for_names(&browser, &[]);
}

#[gpui_kit::test]
fn a_new_namespace_appears_and_the_selection_survives_it(cx: &mut TestAppContext) {
    let (mut harness, source) = namespaced_cluster(cx);
    let browser = harness.browser();
    harness.select_namespaces(&["dev", "prod"]);

    source.send(WatchEvent::Applied(raw("aaa", None, json!({}))));
    harness.wait_for_options(&["aaa", "dev", "idle", "prod"]);
    assert_eq!(harness.picker_values(), ["dev", "prod"]);

    let picker = harness.cx.update(|_, cx| {
        browser
            .read(cx)
            .namespace_picker()
            .expect("a picker")
            .clone()
    });
    harness.click("namespace-picker".into());
    harness.set_query("dev");
    harness.cx.simulate_keystrokes("enter");
    harness.cx.run_until_parked();

    harness.wait_for_names(&browser, &["web"]);
    let values = harness.cx.update(|_, cx| picker.read(cx).selected_values());
    assert_eq!(values, ["prod"]);
}

#[gpui_kit::test]
fn a_deleted_namespace_stays_selected_until_removed(cx: &mut TestAppContext) {
    let (mut harness, source) = namespaced_cluster(cx);
    let browser = harness.browser();
    harness.select_namespaces(&["idle"]);

    source.send(WatchEvent::Deleted {
        key: "uid-idle".to_owned(),
    });
    wait_until(harness.cx, "the namespace to go", |cx| {
        cx.update(|_, cx| browser.read(cx).cluster_namespaces().len() == 2)
    });
    harness.wait_for_options(&["dev", "idle", "prod"]);
    assert_eq!(harness.picker_values(), ["idle"]);
    harness.wait_for_names(&browser, &[]);

    harness.select_namespaces(&[]);
    harness.wait_for_options(&["dev", "prod"]);
    harness.wait_for_names(&browser, &["api", "web"]);
}

#[gpui_kit::test]
fn a_denied_namespace_list_offers_the_tables_namespaces(cx: &mut TestAppContext) {
    let pods = vec![
        raw("web", Some("prod"), json!({})),
        raw("api", Some("dev"), json!({})),
    ];
    let source = Arc::new(ScriptedSource::default().with("Pod", pods));
    let services = Arc::new(FakeServices::new(
        source.clone() as Arc<dyn WatchSource>,
        ContributionSet::default(),
    ));
    let mut harness = harness(cx, services, vec![pod_kind(), namespace_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_options(&["dev", "prod"]);
    let browser = harness.browser();
    assert!(
        !harness
            .cx
            .update(|_, cx| browser.read(cx).namespaces_incomplete())
    );

    source.send(WatchEvent::Denied {
        reason: "namespaces are forbidden".to_owned(),
    });
    wait_until(harness.cx, "the denial", |cx| {
        cx.update(|_, cx| browser.read(cx).namespaces_incomplete())
    });
    harness.wait_for_options(&["dev", "prod"]);

    harness.click("namespace-picker".into());
    assert!(harness.exists("namespaces-incomplete".into()));
}

#[gpui_kit::test]
fn a_cluster_without_namespaces_says_the_list_is_incomplete(cx: &mut TestAppContext) {
    let pods = vec![raw("web", Some("prod"), json!({}))];
    let source = Arc::new(ScriptedSource::default().with("Pod", pods));
    let services = Arc::new(FakeServices::new(source, ContributionSet::default()));
    let mut harness = harness(cx, services, vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_options(&["prod"]);

    harness.click("namespace-picker".into());
    assert!(harness.exists("namespaces-incomplete".into()));
}

// Status colors

fn status_column(paths: &[&str]) -> ColumnContribution {
    ColumnContribution {
        id: "status".into(),
        title: "Status".into(),
        kind: KindRef::new("", "Pod"),
        source: ColumnSource::Status {
            paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        },
    }
}

const WAITING: &str = ".status.containerStatuses[?(@.state.waiting)].state.waiting.reason";

fn crashing_pod() -> Value {
    json!({
        "metadata": {"name": "crashing", "uid": "uid-crashing"},
        "status": {"phase": "Running", "containerStatuses": [
            {"state": {"waiting": {"reason": "CrashLoopBackOff"}}},
        ]},
    })
}

#[gpui_kit::test]
fn a_crash_looping_pod_reads_the_same_in_the_table_and_the_panel(cx: &mut TestAppContext) {
    let unready = pod_of("unready", &[running(false)]);
    let objects = vec![
        raw("crashing", Some("shop"), crashing_pod()),
        raw(
            "healthy",
            Some("shop"),
            json!({"status": {"phase": "Running"}}),
        ),
        raw(
            "strange",
            Some("shop"),
            json!({"status": {"phase": "Reticulating"}}),
        ),
        unready.clone(),
    ];
    let services = Arc::new(FakeServices::new(
        Arc::new(ScriptedSource::default().with("Pod", objects)),
        contributed(vec![status_column(&[WAITING, ".status.phase"])]),
    ));
    services.add_object(&pod_kind(), Some("shop"), crashing_pod());
    services.add_object(&pod_kind(), Some("shop"), unready.data);
    let mut harness = harness(cx, services, vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(4);
    harness.update_browser(|browser, cx| {
        browser.set_sort(Some((SortKey::Name, SortDirection::Ascending)), cx);
    });
    harness.settle();

    let browser = harness.browser();
    let tone = |row: usize, column: usize, harness: &mut Harness<'_>| {
        harness.cx.update(|_, cx| {
            let table = browser.read(cx).table().read(cx);
            table.delegate().cell_tone(row, column)
        })
    };
    // After the checkbox, name, and namespace columns.
    assert_eq!(harness.cells(3).1[0][2], "CrashLoopBackOff");
    assert_eq!(tone(0, 3, &mut harness), Some(Tone::Danger));
    assert_eq!(tone(1, 3, &mut harness), Some(Tone::Success));
    assert_eq!(tone(2, 3, &mut harness), Some(Tone::Neutral));
    assert_eq!(tone(0, 1, &mut harness), None, "the name is not a status");

    harness.open_object(target(pod_kind(), Some("shop"), "crashing"));
    let detail = harness.detail().unwrap();
    let status = harness
        .cx
        .update(|_, cx| detail.read(cx).status().map(|status| status.into_owned()));
    assert_eq!(status.as_deref(), Some("CrashLoopBackOff"));

    // A problem the text does not show colors both the same.
    harness.open_object(target(pod_kind(), Some("shop"), "unready"));
    let detail = harness.detail().unwrap();
    let shown = harness.cx.update(|_, cx| {
        let detail = detail.read(cx);
        let status = detail.status().map(|status| status.into_owned());
        (status, detail.status_tone())
    });
    assert_eq!(shown, (Some("Running".to_owned()), Some(Tone::Warning)));
    assert_eq!(tone(3, 3, &mut harness), Some(Tone::Warning));
    assert!(harness.exists("detail-issues".into()));
}

// Row actions and selection

/// Pods `pod-00` onward in `shop`, sorted by name, all of which can be opened.
fn few_pods<'a>(
    cx: &'a mut TestAppContext,
    count: usize,
    protected: bool,
) -> (Harness<'a>, Arc<FakeServices>, Arc<ScriptedSource>) {
    few(cx, pod_kind(), "pod", count, protected)
}

/// Objects of `kind` named `<prefix>-00` onward in `shop`, sorted by name, all
/// of which can be opened.
fn few<'a>(
    cx: &'a mut TestAppContext,
    kind: ResourceKind,
    prefix: &str,
    count: usize,
    protected: bool,
) -> (Harness<'a>, Arc<FakeServices>, Arc<ScriptedSource>) {
    let names = named(prefix, 0..count);
    let objects = names
        .iter()
        .map(|name| raw(name, Some("shop"), json!({})))
        .collect();
    let source = Arc::new(ScriptedSource::default().with(&kind.kind, objects));
    let services = Arc::new(FakeServices::new(
        source.clone() as Arc<dyn WatchSource>,
        ContributionSet::default(),
    ));
    for name in &names {
        services.add_object(&kind, Some("shop"), owned(name, None));
    }
    let mut harness = harness(cx, services.clone(), vec![kind.clone()], protected);
    harness.open_kind(&kind);
    harness.wait_for_rows(count);
    harness.update_browser(|browser, cx| {
        browser.set_sort(Some((SortKey::Name, SortDirection::Ascending)), cx);
    });
    harness.settle();
    (harness, services, source)
}

impl Harness<'_> {
    /// Lets snapshots from a query or a watch reach the table.
    fn settle(&mut self) {
        self.cx.executor().advance_clock(Duration::from_millis(50));
        self.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(30));
        self.cx.run_until_parked();
    }

    fn click_at(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
        self.cx.run_until_parked();
    }

    fn exists_at(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
    }

    fn check(&mut self, row: usize) {
        self.click_at(("row-check", row));
    }

    fn shift_check(&mut self, row: usize) {
        self.cx.update(|window, cx| {
            window.render_frame(cx);
            let shift = Modifiers {
                shift: true,
                ..Modifiers::default()
            };
            window.click_with_modifiers(("row-check", row), shift, cx);
        });
        self.cx.run_until_parked();
    }

    /// The names of the checked rows, in table order.
    fn checked(&mut self) -> Vec<String> {
        let browser = self.browser();
        self.cx.update(|_, cx| {
            let browser = browser.read(cx);
            let delegate = browser.table().read(cx).delegate();
            browser
                .snapshot()
                .rows
                .iter()
                .filter(|row| delegate.checked().contains(&row.key))
                .map(|row| row.name.to_string())
                .collect()
        })
    }

    fn deleted_names(&self, services: &FakeServices) -> Vec<String> {
        let mut names: Vec<_> = deletions(services)
            .into_iter()
            .map(|target| target.name)
            .collect();
        names.sort();
        names
    }
}

fn names(indices: impl IntoIterator<Item = usize>) -> Vec<String> {
    named("pod", indices)
}

fn named(prefix: &str, indices: impl IntoIterator<Item = usize>) -> Vec<String> {
    indices
        .into_iter()
        .map(|index| format!("{prefix}-{index:02}"))
        .collect()
}

#[gpui_kit::test]
fn pods_offer_logs_and_other_kinds_do_not(cx: &mut TestAppContext) {
    let source = ScriptedSource::default()
        .with("Pod", vec![raw("web", Some("shop"), json!({}))])
        .with("Secret", vec![raw("key", Some("shop"), json!({}))]);
    let services = Arc::new(FakeServices::new(
        Arc::new(source),
        ContributionSet::default(),
    ));
    let mut harness = harness(cx, services, vec![pod_kind(), secret_kind()], false);

    harness.open_kind(&pod_kind());
    assert!(harness.exists_at(("row-logs", 0usize)));
    assert!(harness.exists_at(("row-shell", 0usize)));
    assert!(harness.exists_at(("row-edit", 0usize)));
    assert!(harness.exists_at(("row-delete", 0usize)));

    harness.open_kind(&secret_kind());
    assert!(!harness.exists_at(("row-logs", 0usize)));
    assert!(!harness.exists_at(("row-shell", 0usize)));
    assert!(harness.exists_at(("row-edit", 0usize)));
    assert!(harness.exists_at(("row-delete", 0usize)));
}

#[gpui_kit::test]
fn row_buttons_act_without_opening_the_panel_or_changing_checks(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few_pods(cx, 3, false);
    harness.check(0);

    harness.click_at(("row-delete", 1usize));
    assert!(dialog_open(&mut harness));
    harness.click("object-confirm".into());
    assert_eq!(harness.deleted_names(&services), names([1]));

    assert!(harness.detail().is_none());
    assert_eq!(harness.checked(), names([0]));
}

fn open_panels(harness: &mut Harness<'_>) -> usize {
    let workspace = harness.workspace.clone();
    harness.cx.update(|_, cx| {
        let dock = workspace.read(cx).dock().read(cx);
        let tree = dock.layout(gpui_kit::component::dock::DockPlacement::Center);
        tree.map_or(0, |tree| tree.panels().count())
    })
}

#[gpui_kit::test]
fn row_buttons_open_their_tabs_and_not_the_panel(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 2, false);
    let tab = harness.tab();
    let before = open_panels(&mut harness);

    let panel = gpui_kit::component::dock::PanelId::from(tab.entity_id());
    let workspace = harness.workspace.clone();
    for (opened, button) in ["row-logs", "row-shell", "row-edit"]
        .into_iter()
        .enumerate()
    {
        harness.cx.update(|window, cx| {
            let dock = workspace.read(cx).dock().clone();
            dock.update(cx, |dock, cx| dock.select_panel(panel, window, cx));
        });
        harness.cx.run_until_parked();
        harness.click_at((button, 1usize));
        assert_eq!(open_panels(&mut harness), before + opened + 1, "{button}");
    }

    let detail = harness.cx.update(|_, cx| tab.read(cx).detail().cloned());
    assert!(detail.is_none());
}

#[gpui_kit::test]
fn the_right_click_menu_keeps_its_object_when_rows_move(cx: &mut TestAppContext) {
    let (mut harness, services, source) = few_pods(cx, 3, false);
    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(cell(1, 1), cx);
    });
    harness.cx.run_until_parked();

    let mut first = raw("aaa-first", Some("shop"), json!({}));
    first.key = "uid-first".into();
    source.send(WatchEvent::Applied(first));
    harness.wait_for_rows(4);

    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(ElementId::Integer(4), cx);
    });
    harness.cx.run_until_parked();
    assert!(dialog_open(&mut harness));
    harness.click("object-confirm".into());

    assert_eq!(harness.deleted_names(&services), names([1]));
}

#[gpui_kit::test]
fn a_checkbox_toggles_its_row_and_opens_nothing(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 5, false);

    harness.check(2);
    assert_eq!(harness.checked(), names([2]));
    assert!(harness.detail().is_none());

    harness.check(2);
    assert!(harness.checked().is_empty());

    harness.check(1);
    harness.click_at(cell(3, 1));
    assert!(harness.detail().is_some(), "a row click still opens it");
    assert_eq!(harness.checked(), names([1]));
}

#[gpui_kit::test]
fn shift_selects_a_range_in_either_direction(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 9, false);

    harness.check(3);
    harness.shift_check(7);
    assert_eq!(harness.checked(), names(3..=7));

    harness.update_browser(|browser, cx| browser.clear_checked(cx));
    harness.check(6);
    harness.shift_check(2);
    assert_eq!(harness.checked(), names(2..=6));
    assert!(harness.detail().is_none());
}

#[gpui_kit::test]
fn shift_adds_to_the_selection_and_never_unchecks(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 9, false);

    harness.check(0);
    harness.check(4);
    harness.shift_check(6);
    assert_eq!(harness.checked(), names([0, 4, 5, 6]));

    harness.shift_check(5);
    assert_eq!(harness.checked(), names([0, 4, 5, 6]));
}

#[gpui_kit::test]
fn shift_follows_the_order_shown_after_sorting(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 6, false);

    harness.check(1);
    harness.update_browser(|browser, cx| {
        browser.set_sort(Some((SortKey::Name, SortDirection::Descending)), cx);
    });
    harness.settle();
    // Descending, so pod-01 is at row 4 and row 2 is pod-03.
    harness.shift_check(2);

    assert_eq!(harness.checked(), ["pod-03", "pod-02", "pod-01"]);
}

#[gpui_kit::test]
fn shift_with_no_earlier_click_checks_only_that_row(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 6, false);

    harness.shift_check(3);
    assert_eq!(harness.checked(), names([3]));
}

#[gpui_kit::test]
fn shift_after_the_earlier_row_left_checks_only_that_row(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 6, false);

    harness.check(1);
    harness.update_browser(|browser, cx| browser.set_filter("pod-0", cx));
    harness.settle();
    harness.update_browser(|browser, cx| browser.set_filter("pod-05", cx));
    harness.settle();
    harness.update_browser(|browser, cx| browser.set_filter("", cx));
    harness.settle();

    harness.shift_check(4);
    assert_eq!(harness.checked(), names([4]));
}

#[gpui_kit::test]
fn the_header_checkbox_selects_every_row_shown_and_clears(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 5, false);
    harness.update_browser(|browser, cx| browser.set_filter("pod-0", cx));
    harness.settle();

    harness.check(1);
    harness.click("select-all".into());
    assert_eq!(harness.checked(), names(0..5));

    harness.click("select-all".into());
    assert!(harness.checked().is_empty());
}

#[gpui_kit::test]
fn checks_stay_on_their_objects_as_rows_arrive(cx: &mut TestAppContext) {
    let (mut harness, _, source) = few_pods(cx, 4, false);
    harness.check(2);

    let mut first = raw("aaa-first", Some("shop"), json!({}));
    first.key = "uid-first".into();
    source.send(WatchEvent::Applied(first));
    harness.wait_for_rows(5);

    assert_eq!(harness.checked(), names([2]));
}

#[gpui_kit::test]
fn a_row_hidden_by_a_filter_stops_being_checked(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 4, false);
    harness.check(0);
    harness.check(1);

    harness.update_browser(|browser, cx| browser.set_filter("pod-01", cx));
    harness.settle();
    assert_eq!(harness.checked(), names([1]));

    harness.update_browser(|browser, cx| browser.set_filter("", cx));
    harness.settle();
    assert_eq!(harness.checked(), names([1]));
}

#[gpui_kit::test]
fn a_checked_object_deleted_elsewhere_leaves_the_count(cx: &mut TestAppContext) {
    let (mut harness, _, source) = few_pods(cx, 4, false);
    harness.check(0);
    harness.check(1);
    assert!(harness.exists("checked-count".into()));

    source.send(WatchEvent::Deleted {
        key: "uid-pod-01".into(),
    });
    harness.wait_for_rows(3);

    assert_eq!(harness.checked(), names([0]));
}

#[gpui_kit::test]
fn the_selection_bar_appears_with_checks_and_clears_them(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 3, false);
    assert!(!harness.exists("checked-count".into()));

    harness.check(0);
    assert!(harness.exists("checked-count".into()));

    harness.click("clear-checked".into());
    assert!(harness.checked().is_empty());
    assert!(!harness.exists("checked-count".into()));
}

#[gpui_kit::test]
#[ignore = "run in release mode"]
fn selecting_every_row_of_ten_thousand_is_quick(cx: &mut TestAppContext) {
    let (mut harness, _) = selectable(cx);
    let browser = harness.browser();
    harness.cx.update(|window, cx| window.render_frame(cx));

    // Timed without the simulated mouse, which is most of a click in a test.
    let table = harness.cx.update(|_, cx| browser.read(cx).table().clone());
    let started = std::time::Instant::now();
    harness.cx.update(|window, cx| {
        table.update(cx, |table, cx| {
            table.delegate_mut().click_header_checkbox();
            cx.notify();
        });
        window.render_frame(cx);
    });
    let elapsed = started.elapsed();

    let checked = harness.cx.update(|_, cx| {
        let table = browser.read(cx).table().read(cx);
        table.delegate().checked().len()
    });
    assert_eq!(checked, TEN_THOUSAND);
    assert!(elapsed < Duration::from_millis(100), "{elapsed:?}");
}

// Deleting several objects

#[gpui_kit::test]
fn several_objects_are_listed_and_nothing_goes_until_confirmed(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few_pods(cx, 4, false);
    harness.check(0);
    harness.shift_check(2);

    harness.click("delete-checked".into());

    assert!(harness.exists("object-confirmation".into()));
    assert!(harness.exists("object-list".into()));
    for row in 0..3usize {
        assert!(harness.exists_at(("object-item", row)));
    }
    assert!(!harness.exists_at(("object-item", 3usize)));

    harness.cx.update(|window, cx| window.press("enter", cx));
    harness.cx.run_until_parked();
    assert!(deletions(&services).is_empty());

    harness.click("object-confirm".into());
    assert_eq!(harness.deleted_names(&services), names(0..3));
    assert!(!dialog_open(&mut harness));
    assert!(harness.checked().is_empty());
}

#[gpui_kit::test]
fn several_objects_on_a_protected_cluster_need_the_cluster_name(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few_pods(cx, 3, true);
    harness.check(0);
    harness.check(1);
    harness.click("delete-checked".into());

    assert!(!harness.exists("object-confirm".into()));
    type_name(&mut harness, "pod-00");
    assert!(!harness.exists("object-confirm".into()));

    type_name(&mut harness, CONTEXT);
    assert!(harness.exists("object-confirm".into()));
    assert!(deletions(&services).is_empty());
}

#[gpui_kit::test]
fn a_row_delete_on_a_protected_cluster_needs_the_object_name(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 3, true);
    harness.click_at(("row-delete", 1usize));

    type_name(&mut harness, CONTEXT);
    assert!(!harness.exists("object-confirm".into()));

    type_name(&mut harness, "pod-01");
    assert!(harness.exists("object-confirm".into()));
}

#[gpui_kit::test]
fn a_failure_leaves_the_rest_deleted_and_only_it_is_retried(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few_pods(cx, 3, false);
    services
        .action_errors
        .lock()
        .unwrap()
        .insert("pod-01".into(), ObjectError::Denied("forbidden".into()));
    harness.click("select-all".into());
    harness.click("delete-checked".into());

    harness.click("object-confirm".into());

    assert!(dialog_open(&mut harness), "the failure keeps it open");
    assert_eq!(harness.deleted_names(&services), names(0..3));
    assert!(harness.exists_at(("object-item", 0usize)));
    assert!(!harness.exists_at(("object-item", 1usize)));
    assert_eq!(harness.checked(), names([1]));

    services.deleted.lock().unwrap().clear();
    harness.click("object-confirm".into());

    assert_eq!(harness.deleted_names(&services), names([1]));
    assert!(!dialog_open(&mut harness));
    assert!(harness.checked().is_empty());
}

#[gpui_kit::test]
fn an_object_already_gone_counts_as_deleted(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few_pods(cx, 2, false);
    services
        .action_errors
        .lock()
        .unwrap()
        .insert("pod-00".into(), ObjectError::NotFound("gone".into()));
    harness.click("select-all".into());
    harness.click("delete-checked".into());

    harness.click("object-confirm".into());

    assert!(!dialog_open(&mut harness));
    assert!(harness.checked().is_empty());
}

#[gpui_kit::test]
fn cancelling_starts_no_more_deletions(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few_pods(cx, 12, false);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *services.action_gate.lock().unwrap() = Some(gate.clone());
    harness.click("select-all".into());
    harness.click("delete-checked".into());

    harness.click("object-confirm".into());
    assert_eq!(deletions(&services).len(), 8, "at most eight at once");
    assert!(harness.exists("object-progress".into()));

    harness.click("object-cancel".into());
    gate.add_permits(12);
    harness.settle();

    assert_eq!(deletions(&services).len(), 8);
    assert!(!dialog_open(&mut harness));
}

#[gpui_kit::test]
fn escape_during_deletion_starts_no_more_of_them(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few_pods(cx, 12, false);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *services.action_gate.lock().unwrap() = Some(gate.clone());
    harness.click("select-all".into());
    harness.click("delete-checked".into());
    harness.click("object-confirm".into());

    harness.cx.update(|window, cx| window.press("escape", cx));
    harness.cx.run_until_parked();
    gate.add_permits(12);
    harness.settle();

    assert_eq!(deletions(&services).len(), 8);
    assert!(!dialog_open(&mut harness));
}

#[gpui_kit::test]
fn deleting_the_open_object_with_others_closes_the_panel(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 3, false);
    harness.click_at(cell(1, 1));
    harness.wait_for_detail();
    harness.click("select-all".into());
    harness.click("delete-checked".into());

    harness.click("object-confirm".into());

    assert!(harness.detail().is_none());
}

// Restarting and running

fn stateful_set_kind() -> ResourceKind {
    kind("apps", "StatefulSet", "statefulsets", true)
}

fn cronjob_kind() -> ResourceKind {
    kind("batch", "CronJob", "cronjobs", true)
}

fn job_kind() -> ResourceKind {
    kind("batch", "Job", "jobs", true)
}

fn sorted_names(targets: &Mutex<Vec<ObjectTarget>>) -> Vec<String> {
    let mut names: Vec<_> = targets
        .lock()
        .unwrap()
        .iter()
        .map(|target| target.name.clone())
        .collect();
    names.sort();
    names
}

fn notification_count(harness: &mut Harness<'_>) -> usize {
    harness
        .cx
        .update(|window, cx| window.notifications(cx).len())
}

#[gpui_kit::test]
fn workloads_offer_restart_and_cronjobs_offer_run(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few(cx, deployment_kind(), "web", 2, false);
    assert!(harness.exists_at(("row-restart", 0usize)));
    assert!(!harness.exists_at(("row-run", 0usize)));
    assert!(!harness.exists("restart-checked".into()));
    harness.check(0);
    assert!(harness.exists("restart-checked".into()));
    assert!(!harness.exists("run-checked".into()));
}

#[gpui_kit::test]
fn cronjobs_offer_run_and_not_restart(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few(cx, cronjob_kind(), "backup", 2, false);
    assert!(harness.exists_at(("row-run", 0usize)));
    assert!(!harness.exists_at(("row-restart", 0usize)));
    harness.check(0);
    assert!(harness.exists("run-checked".into()));
    assert!(!harness.exists("restart-checked".into()));
}

#[gpui_kit::test]
fn pods_offer_neither_restart_nor_run(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 2, false);
    assert!(!harness.exists_at(("row-restart", 0usize)));
    assert!(!harness.exists_at(("row-run", 0usize)));
    harness.check(0);
    assert!(!harness.exists("restart-checked".into()));
    assert!(!harness.exists("run-checked".into()));
}

#[gpui_kit::test]
fn a_row_restart_waits_for_a_click_and_changes_no_checks(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few(cx, deployment_kind(), "web", 3, false);
    harness.check(0);

    harness.click_at(("row-restart", 1usize));
    assert!(dialog_open(&mut harness));
    harness.cx.update(|window, cx| window.press("enter", cx));
    harness.cx.run_until_parked();
    assert!(services.restarted.lock().unwrap().is_empty());

    harness.click("object-confirm".into());

    assert_eq!(sorted_names(&services.restarted), named("web", [1]));
    assert!(!dialog_open(&mut harness));
    assert!(harness.detail().is_none());
    assert_eq!(harness.checked(), named("web", [0]));
}

#[gpui_kit::test]
fn the_right_click_menu_offers_restart_first(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few(cx, deployment_kind(), "web", 2, false);
    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(cell(1, 1), cx);
    });
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(ElementId::Integer(0), cx);
    });
    harness.cx.run_until_parked();

    harness.click("object-confirm".into());
    assert_eq!(sorted_names(&services.restarted), named("web", [1]));
}

#[gpui_kit::test]
fn restarting_several_lists_them_and_keeps_them_checked(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few(cx, deployment_kind(), "web", 4, false);
    harness.check(0);
    harness.shift_check(2);

    harness.click("restart-checked".into());
    for row in 0..3usize {
        assert!(harness.exists_at(("object-item", row)));
    }
    assert!(services.restarted.lock().unwrap().is_empty());

    harness.click("object-confirm".into());

    assert_eq!(sorted_names(&services.restarted), named("web", 0..3));
    assert!(!dialog_open(&mut harness));
    assert_eq!(harness.checked(), named("web", 0..3));
}

#[gpui_kit::test]
fn a_restart_on_a_protected_cluster_needs_a_typed_name(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few(cx, deployment_kind(), "web", 3, true);
    harness.click_at(("row-restart", 1usize));
    assert!(!harness.exists("object-confirm".into()));
    type_name(&mut harness, "web-01");
    assert!(harness.exists("object-confirm".into()));
    harness.click("object-cancel".into());

    harness.check(0);
    harness.check(1);
    harness.click("restart-checked".into());
    type_name(&mut harness, "web-00");
    assert!(!harness.exists("object-confirm".into()));
    type_name(&mut harness, CONTEXT);
    assert!(harness.exists("object-confirm".into()));
}

#[gpui_kit::test]
fn a_restart_failure_is_listed_and_only_it_is_retried(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few(cx, deployment_kind(), "web", 3, false);
    let mut errors = services.action_errors.lock().unwrap();
    errors.insert("web-01".into(), ObjectError::Denied("forbidden".into()));
    errors.insert("web-02".into(), ObjectError::NotFound("gone".into()));
    drop(errors);
    harness.click("select-all".into());
    harness.click("restart-checked".into());

    harness.click("object-confirm".into());

    assert!(dialog_open(&mut harness), "the failures keep it open");
    assert_eq!(sorted_names(&services.restarted), named("web", 0..3));
    assert!(harness.exists_at(("object-item", 0usize)));
    assert!(harness.exists_at(("object-item", 1usize)));
    assert!(!harness.exists_at(("object-item", 2usize)));

    services.restarted.lock().unwrap().clear();
    harness.click("object-confirm".into());

    assert_eq!(sorted_names(&services.restarted), named("web", [1, 2]));
    assert!(!dialog_open(&mut harness));
    assert_eq!(harness.checked(), named("web", 0..3));
}

#[gpui_kit::test]
fn cancelling_starts_no_more_restarts(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few(cx, deployment_kind(), "web", 12, false);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *services.action_gate.lock().unwrap() = Some(gate.clone());
    harness.click("select-all".into());
    harness.click("restart-checked".into());
    harness.click("object-confirm".into());
    assert!(harness.exists("object-progress".into()));

    harness.click("object-cancel".into());
    gate.add_permits(12);
    harness.settle();

    assert_eq!(services.restarted.lock().unwrap().len(), 8);
    assert!(!dialog_open(&mut harness));
}

#[gpui_kit::test]
fn a_row_run_names_the_created_job(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few(cx, cronjob_kind(), "backup", 2, false);

    harness.click_at(("row-run", 0usize));
    assert!(services.ran.lock().unwrap().is_empty());
    assert_eq!(notification_count(&mut harness), 0);

    harness.click("object-confirm".into());

    assert_eq!(sorted_names(&services.ran), named("backup", [0]));
    assert!(!dialog_open(&mut harness));
    assert_eq!(notification_count(&mut harness), 1);
}

#[gpui_kit::test]
fn a_retried_run_starts_only_the_failed_cronjob_and_names_every_job_once(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few(cx, cronjob_kind(), "backup", 3, false);
    services
        .action_errors
        .lock()
        .unwrap()
        .insert("backup-01".into(), ObjectError::Denied("forbidden".into()));
    harness.click("select-all".into());
    harness.click("run-checked".into());

    harness.click("object-confirm".into());

    assert!(dialog_open(&mut harness));
    assert!(harness.exists_at(("object-item", 0usize)));
    assert!(!harness.exists_at(("object-item", 1usize)));
    assert_eq!(notification_count(&mut harness), 0);

    harness.click("object-confirm".into());

    assert_eq!(
        sorted_names(&services.ran),
        named("backup", [0, 1, 1, 2]),
        "one failed attempt and one run for each CronJob"
    );
    assert!(!dialog_open(&mut harness));
    assert_eq!(notification_count(&mut harness), 1);
}

#[gpui_kit::test]
fn closing_after_a_partial_run_still_names_the_created_jobs(cx: &mut TestAppContext) {
    let (mut harness, services, _) = few(cx, cronjob_kind(), "backup", 2, false);
    services
        .action_errors
        .lock()
        .unwrap()
        .insert("backup-01".into(), ObjectError::Denied("forbidden".into()));
    harness.click("select-all".into());
    harness.click("run-checked".into());
    harness.click("object-confirm".into());
    assert_eq!(notification_count(&mut harness), 0);

    harness.click("object-cancel".into());

    assert!(!dialog_open(&mut harness));
    assert_eq!(notification_count(&mut harness), 1);
}

fn detailed_kind(cx: &mut TestAppContext, kind: ResourceKind) -> Harness<'_> {
    let services = Arc::new(FakeServices::idle());
    services.add_object(&kind, Some("shop"), owned("one", None));
    let mut harness = harness(cx, services, vec![kind.clone()], false);
    harness.open_object(target(kind, Some("shop"), "one"));
    harness
}

#[gpui_kit::test]
fn the_panel_offers_restart_for_a_stateful_set(cx: &mut TestAppContext) {
    let mut harness = detailed_kind(cx, stateful_set_kind());
    assert!(harness.exists("restart-object".into()));
    assert!(!harness.exists("run-object".into()));

    harness.click("restart-object".into());
    harness.click("object-confirm".into());

    assert!(!dialog_open(&mut harness));
    assert!(harness.detail().is_some(), "a restart keeps the panel open");
}

#[gpui_kit::test]
fn the_panel_offers_run_for_a_cronjob(cx: &mut TestAppContext) {
    let mut harness = detailed_kind(cx, cronjob_kind());
    assert!(harness.exists("run-object".into()));
    assert!(!harness.exists("restart-object".into()));
}

#[gpui_kit::test]
fn the_panel_offers_neither_for_a_job(cx: &mut TestAppContext) {
    let mut harness = detailed_kind(cx, job_kind());
    assert!(!harness.exists("run-object".into()));
    assert!(!harness.exists("restart-object".into()));
}

// Detail panel

#[gpui_kit::test]
fn the_panel_closes_and_the_same_row_opens_again(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 3, false);
    harness.check(0);
    harness.click_at(cell(1, 1));
    harness.wait_for_detail();

    harness.click("close-detail".into());

    assert!(harness.detail().is_none());
    let browser = harness.browser();
    let open = harness
        .cx
        .update(|_, cx| browser.read(cx).selected().cloned());
    assert!(open.is_none());
    assert_eq!(selected_row(&browser, &mut harness), None);
    assert_eq!(harness.checked(), names([0]), "checks survive closing");

    harness.click_at(cell(1, 1));
    harness.wait_for_detail();
    assert!(harness.detail().is_some());
}

#[gpui_kit::test]
fn escape_in_the_table_closes_the_panel(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 3, false);
    harness.click_at(cell(1, 1));
    harness.wait_for_detail();

    harness.cx.update(|window, cx| window.press("escape", cx));
    harness.cx.run_until_parked();

    assert!(harness.detail().is_none());
}

#[gpui_kit::test]
fn escape_closes_the_panel_while_its_row_is_scrolled_away(cx: &mut TestAppContext) {
    let (mut harness, _) = selectable(cx);
    harness.cx.update(|window, cx| window.render_frame(cx));
    harness.click_at(cell(3, 1));
    harness.wait_for_detail();
    let browser = harness.browser();

    harness.cx.update(|window, cx| {
        browser.update(cx, |browser, cx| {
            browser
                .table()
                .update(cx, |table, cx| table.scroll_to_row(5_000, cx));
        });
        window.render_frame(cx);
    });
    harness.cx.update(|window, cx| window.render_frame(cx));
    harness.cx.run_until_parked();
    assert_eq!(selected_row(&browser, &mut harness), None);

    harness.cx.update(|window, cx| window.press("escape", cx));
    harness.cx.run_until_parked();

    assert!(harness.detail().is_none());
}

fn detailed_pod() -> Value {
    json!({
        "metadata": {
            "name": "web",
            "uid": "uid-web",
            "labels": {"app": "web", "tier": "front"},
            "annotations": {"note": "kept in full"},
        },
        "status": {"conditions": [
            {"type": "Ready", "status": "False", "reason": "Crash", "message": "back-off"},
            {"type": "DiskPressure", "status": "True"},
        ]},
    })
}

fn detailed(cx: &mut TestAppContext, object: Value, kind: ResourceKind) -> Harness<'_> {
    let services = Arc::new(FakeServices::idle());
    services.add_object(&kind, Some("shop"), object);
    services.events.lock().unwrap().push(EventRecord {
        kind: "Warning".into(),
        reason: "BackOff".into(),
        message: "restarting failed container".into(),
        count: 3,
        last_seen: None,
    });
    let mut harness = harness(cx, services, vec![pod_kind(), secret_kind()], false);
    harness.open_object(target(kind, Some("shop"), "web"));
    harness
}

#[gpui_kit::test]
fn labels_conditions_and_events_have_their_sections(cx: &mut TestAppContext) {
    let mut harness = detailed(cx, detailed_pod(), pod_kind());
    let detail = harness.detail().unwrap();
    wait_until(harness.cx, "the events", |cx| {
        cx.update(|_, cx| !detail.read(cx).events().is_empty())
    });

    assert!(harness.exists("detail-labels".into()));
    assert!(harness.exists("detail-conditions".into()));
    assert!(harness.exists_at(("detail-event", 0usize)));
    assert!(harness.exists("detail-header".into()));
    let tones = harness.cx.update(|_, cx| {
        let conditions = detail.read(cx).conditions();
        conditions.iter().map(|c| c.tone).collect::<Vec<_>>()
    });
    assert_eq!(tones, [Tone::Warning, Tone::Danger]);
}

#[gpui_kit::test]
fn the_filter_button_beside_a_label_filters_the_table_by_it(cx: &mut TestAppContext) {
    let pods = ["api", "web"].map(|app| RawObject {
        labels: [("app", app), ("tier", "front")]
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .into(),
        ..raw(app, Some("shop"), json!({}))
    });
    let source = Arc::new(ScriptedSource::default().with("Pod", pods.to_vec()));
    let services = Arc::new(FakeServices::new(
        source as Arc<dyn WatchSource>,
        ContributionSet::default(),
    ));
    services.add_object(&pod_kind(), Some("shop"), detailed_pod());
    let mut harness = harness(cx, services, vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(2);
    harness.update_browser(|browser, cx| browser.set_labels("tier=front", cx));
    harness.open_object(target(pod_kind(), Some("shop"), "web"));

    harness.click("filter-label-app".into());

    let browser = harness.browser();
    harness.wait_for_names(&browser, &["web"]);
    let selector = harness
        .cx
        .update(|_, cx| browser.read(cx).label_selector(cx).to_string());
    assert_eq!(selector, "app=web");
    assert!(harness.detail().is_some(), "the panel stays open");
}
#[gpui_kit::test]
fn conditions_are_tags_and_only_those_with_a_reason_add_a_line(cx: &mut TestAppContext) {
    let mut harness = detailed(cx, detailed_pod(), pod_kind());
    let detail = harness.detail().unwrap();

    let shown = harness.cx.update(|_, cx| {
        let conditions = detail.read(cx).conditions();
        conditions
            .iter()
            .map(|c| (c.label(), c.detail()))
            .collect::<Vec<_>>()
    });

    assert_eq!(
        shown,
        [
            (
                "Ready=False".to_owned(),
                Some("Ready: Crash — back-off".to_owned())
            ),
            ("DiskPressure=True".to_owned(), None),
        ]
    );
    assert!(harness.exists_at(("condition", 0usize)));
    assert!(harness.exists_at(("condition", 1usize)));
    assert!(harness.exists_at(("condition-detail", 0usize)));
    assert!(!harness.exists_at(("condition-detail", 1usize)));
}

#[gpui_kit::test]
fn events_can_be_scrolled_into_view_below_a_tall_panel(cx: &mut TestAppContext) {
    let conditions: Vec<Value> = (0..40)
        .map(|index| {
            json!({"type": format!("Check{index}"), "status": "True", "reason": "Fine",
                "message": "a message long enough to need its own line in the panel"})
        })
        .collect();
    let object = json!({
        "metadata": {"name": "web", "uid": "uid-web"},
        "status": {"conditions": conditions},
    });
    let mut harness = detailed(cx, object, pod_kind());
    let detail = harness.detail().unwrap();
    wait_until(harness.cx, "the events", |cx| {
        cx.update(|_, cx| !detail.read(cx).events().is_empty())
    });

    let bounds = |id: ElementId, harness: &mut Harness<'_>| {
        harness.cx.update(|window, cx| {
            window.render_frame(cx);
            window.try_find(id).expect("the element").bounds()
        })
    };
    let body = bounds("detail-body".into(), &mut harness);
    let event = ElementId::from(("detail-event", 0usize));
    assert!(body.size.height < gpui_kit::px(1000.), "{body:?}");
    assert!(bounds(event.clone(), &mut harness).top() > body.bottom());

    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.scroll(
            "detail-body",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-5000.))),
            cx,
        );
    });
    harness.cx.run_until_parked();

    let shown = bounds(event, &mut harness);
    assert!(shown.bottom() <= body.bottom(), "{shown:?} in {body:?}");
    assert!(shown.top() >= body.top(), "{shown:?} in {body:?}");
}

#[gpui_kit::test]
fn a_short_window_scrolls_the_panel_rather_than_squashing_it(cx: &mut TestAppContext) {
    let mut harness = detailed(cx, detailed_pod(), pod_kind());
    let detail = harness.detail().unwrap();
    wait_until(harness.cx, "the events", |cx| {
        cx.update(|_, cx| !detail.read(cx).events().is_empty())
    });

    let height = gpui_kit::px(400.);
    harness
        .cx
        .simulate_resize(gpui_kit::size(gpui_kit::px(1280.), height));
    harness.cx.run_until_parked();

    for id in [
        "detail-summary",
        "detail-labels",
        "detail-conditions",
        "detail-events",
    ] {
        let bounds = harness.cx.update(|window, cx| {
            window.render_frame(cx);
            let found = window.try_find(SharedString::from(id));
            found.expect("the section").bounds()
        });
        assert!(bounds.size.height > gpui_kit::px(20.), "{id}: {bounds:?}");
    }
}

#[gpui_kit::test]
fn a_pod_with_no_events_says_so(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 1, false);
    assert!(!harness.exists("no-events".into()));

    harness.click_at(cell(0, 1));
    harness.wait_for_detail();

    assert!(harness.exists("no-events".into()));
}

#[gpui_kit::test]
fn annotations_start_collapsed_and_show_values(cx: &mut TestAppContext) {
    let mut harness = detailed(cx, detailed_pod(), pod_kind());
    let detail = harness.detail().unwrap();

    harness.click("toggle-annotations".into());

    assert!(harness.exists("detail-annotations".into()));
    let shown = harness.cx.update(|_, cx| {
        let detail = detail.read(cx);
        detail.annotations(detail.object().unwrap())
    });
    assert_eq!(
        shown,
        [("note".to_owned(), Some("kept in full".to_owned()))]
    );
}

#[gpui_kit::test]
fn a_secret_shows_annotation_keys_but_never_their_values(cx: &mut TestAppContext) {
    let secret = json!({
        "metadata": {
            "name": "web",
            "uid": "uid-web",
            "annotations": {"last-applied": "{\"data\":{\"password\":\"c2VjcmV0\"}}"},
        },
        "data": {"password": "c2VjcmV0"},
    });
    let mut harness = detailed(cx, secret, secret_kind());
    let detail = harness.detail().unwrap();

    harness.click("toggle-annotations".into());

    let shown = harness.cx.update(|_, cx| {
        let detail = detail.read(cx);
        detail.annotations(detail.object().unwrap())
    });
    assert_eq!(shown, [("last-applied".to_owned(), None)]);
}

fn service_kind() -> ResourceKind {
    kind("", "Service", "services", true)
}

/// A pod and a service that declare ports, and a secret that cannot be forwarded to.
fn forwardable(cx: &mut TestAppContext) -> (Harness<'_>, Arc<FakeServices>) {
    let pod = json!({
        "metadata": {"name": "web", "namespace": "shop", "uid": "uid-web"},
        "spec": {"containers": [{"name": "app", "ports": [{"containerPort": 8080}]}]},
    });
    let service = json!({
        "metadata": {"name": "front", "namespace": "shop", "uid": "uid-front"},
        "spec": {"ports": [{"port": 80, "targetPort": 8080}]},
    });
    let source = ScriptedSource::default()
        .with("Pod", vec![raw("web", Some("shop"), pod.clone())])
        .with("Service", vec![raw("front", Some("shop"), service.clone())])
        .with("Secret", vec![raw("key", Some("shop"), json!({}))]);
    let services = Arc::new(FakeServices::new(
        Arc::new(source),
        ContributionSet::default(),
    ));
    services.add_object(&pod_kind(), Some("shop"), pod);
    services.add_object(&service_kind(), Some("shop"), service);
    let resources = vec![pod_kind(), service_kind(), secret_kind()];
    (harness(cx, services.clone(), resources, false), services)
}

impl Harness<'_> {
    fn forward_dialog(&mut self) -> Entity<ForwardDialog> {
        let tab = self.tab();
        self.cx
            .update(|_, cx| tab.read(cx).forward_dialog().expect("an open dialog"))
    }

    fn restart_dialog(&mut self) -> Entity<ForwardDialog> {
        let shell = self.shell.clone();
        self.cx.update(|_, cx| {
            let tab = shell.read(cx).forwards_tab().expect("the forwards tab");
            tab.read(cx).dialog().expect("an open dialog")
        })
    }

    fn set_field(&mut self, dialog: &Entity<ForwardDialog>, field: ForwardField, text: &str) {
        self.cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| dialog.set_field(field, text, window, cx));
        });
        self.cx.run_until_parked();
    }

    fn requested(&mut self, dialog: &Entity<ForwardDialog>) -> Option<ForwardRequest> {
        self.cx.update(|_, cx| dialog.read(cx).request(cx))
    }

    /// Each listed forward's request and state.
    fn forwards(&mut self) -> Vec<(ForwardRequest, ForwardState)> {
        self.cx.update(|_, cx| {
            let registry = cx.global::<SharedForwards>().0.read(cx);
            registry
                .entries()
                .iter()
                .map(|entry| (entry.request.clone(), entry.state.clone()))
                .collect()
        })
    }

    fn wait_for_forwards(
        &mut self,
        what: &str,
        mut done: impl FnMut(&[(ForwardRequest, ForwardState)]) -> bool,
    ) {
        let started = std::time::Instant::now();
        loop {
            self.cx.run_until_parked();
            if done(&self.forwards()) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Opens the dialog from the first row of `kind` and waits for the port the
    /// object declares.
    fn open_forward(&mut self, kind: &ResourceKind, port: u16) -> Entity<ForwardDialog> {
        self.open_kind(kind);
        self.click_at(("row-forward", 0usize));
        assert!(dialog_open(self));
        let dialog = self.forward_dialog();
        wait_until(self.cx, "the declared port", |cx| {
            cx.update(|_, cx| dialog.read(cx).request(cx).map(|request| request.port)) == Some(port)
        });
        dialog
    }

    fn start_pod_forward(&mut self) {
        self.open_forward(&pod_kind(), 8080);
        self.click("forward-start".into());
        self.wait_for_forwards("the forward", |forwards| forwards.len() == 1);
    }
}

fn pod_request(name: &str, local_port: Option<u16>) -> ForwardRequest {
    ForwardRequest {
        kind: ForwardKind::Pod,
        namespace: "shop".into(),
        name: name.into(),
        port: 8080,
        local_port,
    }
}

#[gpui_kit::test]
fn pods_and_services_offer_forwarding_and_other_kinds_do_not(cx: &mut TestAppContext) {
    let (mut harness, _) = forwardable(cx);
    harness.open_kind(&pod_kind());
    assert!(harness.exists_at(("row-forward", 0usize)));
    harness.open_kind(&service_kind());
    assert!(harness.exists_at(("row-forward", 0usize)));
    harness.open_kind(&secret_kind());
    assert!(!harness.exists_at(("row-forward", 0usize)));

    harness.open_object(ObjectTarget {
        kind: service_kind(),
        namespace: Some("shop".into()),
        name: "front".into(),
    });
    assert!(harness.exists("open-forward".into()));
}

#[gpui_kit::test]
fn a_pod_forward_uses_the_declared_port_and_shows_the_picked_local_port(cx: &mut TestAppContext) {
    let (mut harness, services) = forwardable(cx);
    harness.start_pod_forward();

    assert!(!dialog_open(&mut harness));
    let started: Vec<_> = services
        .forwards
        .lock()
        .unwrap()
        .iter()
        .map(|forward| forward.request.clone())
        .collect();
    assert_eq!(started, [pod_request("web", None)]);
    let (request, state) = harness.forwards().remove(0);
    assert_ne!(
        request.local_port.unwrap_or_default(),
        0,
        "the picked port is shown"
    );
    assert_eq!(state, ForwardState::Starting);
    assert!(
        harness.exists_at(("forward-ports", 0usize)),
        "the list opened"
    );

    let active = ForwardState::Active {
        pod: "web".into(),
        port: 8080,
    };
    services.forwards.lock().unwrap()[0].set_state(active.clone());
    harness.wait_for_forwards("the active state", |forwards| forwards[0].1 == active);
}

#[gpui_kit::test]
fn a_service_forward_asks_for_a_service_port(cx: &mut TestAppContext) {
    let (mut harness, services) = forwardable(cx);
    harness.open_forward(&service_kind(), 80);
    harness.click("forward-start".into());
    harness.wait_for_forwards("the forward", |forwards| forwards.len() == 1);
    let request = services.forwards.lock().unwrap()[0].request.clone();
    assert_eq!(request.kind, ForwardKind::Service);
    assert_eq!((request.name.as_str(), request.port), ("front", 80));
}

#[gpui_kit::test]
fn a_local_port_in_use_is_reported_and_starts_nothing(cx: &mut TestAppContext) {
    let (mut harness, services) = forwardable(cx);
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let dialog = harness.open_forward(&pod_kind(), 8080);
    harness.set_field(&dialog, ForwardField::LocalPort, &port.to_string());

    harness.click("forward-start".into());

    assert!(dialog_open(&mut harness));
    let error = harness
        .cx
        .update(|_, cx| dialog.read(cx).error().map(str::to_owned));
    assert!(error.unwrap().contains(&port.to_string()));
    assert!(harness.exists("forward-error".into()));
    assert!(services.forwards.lock().unwrap().is_empty());
    assert!(harness.forwards().is_empty());
}

#[gpui_kit::test]
fn an_invalid_port_cannot_be_started(cx: &mut TestAppContext) {
    let (mut harness, _) = forwardable(cx);
    let dialog = harness.open_forward(&pod_kind(), 8080);
    harness.set_field(&dialog, ForwardField::Port, "70000");
    assert_eq!(harness.requested(&dialog), None);
    harness.set_field(&dialog, ForwardField::Port, "8080");
    harness.set_field(&dialog, ForwardField::LocalPort, "local");
    assert_eq!(harness.requested(&dialog), None);
}

#[gpui_kit::test]
fn a_forward_outlives_its_tab_and_stopping_it_releases_it(cx: &mut TestAppContext) {
    let (mut harness, services) = forwardable(cx);
    harness.start_pod_forward();
    let tab = harness.tab().entity_id();
    let shell = harness.shell.clone();
    harness
        .cx
        .update(|_, cx| shell.update(cx, |shell, cx| shell.request_close(tab, cx)));
    harness.cx.run_until_parked();
    assert!(harness.cx.update(|_, cx| shell.read(cx).tab(tab).is_none()));
    assert_eq!(harness.forwards().len(), 1);

    harness.click_at(("forward-stop", 0usize));

    assert!(harness.forwards().is_empty());
    assert!(services.forwards.lock().unwrap()[0].feed.stopped());
    assert!(harness.exists("no-forwards".into()));
}

#[gpui_kit::test]
fn a_forward_leaves_the_list_when_its_session_ends(cx: &mut TestAppContext) {
    let (mut harness, services) = forwardable(cx);
    harness.start_pod_forward();
    drop(services.forwards.lock().unwrap().remove(0));
    harness.wait_for_forwards("the forward to go", <[_]>::is_empty);
}

#[gpui_kit::test]
fn a_failed_forward_can_be_restarted_against_another_pod(cx: &mut TestAppContext) {
    let (mut harness, services) = forwardable(cx);
    harness.start_pod_forward();
    let local_port = harness.forwards()[0].0.local_port;
    assert!(!harness.exists_at(("forward-restart", 0usize)));

    services.forwards.lock().unwrap()[0].fail(ForwardFailure::PodDeleted);
    let failed = ForwardState::Failed(ForwardFailure::PodDeleted);
    harness.wait_for_forwards("the failure", |forwards| forwards[0].1 == failed);
    harness.click_at(("forward-restart", 0usize));
    let dialog = harness.restart_dialog();
    assert_eq!(
        harness.requested(&dialog),
        Some(pod_request("web", local_port))
    );
    harness.set_field(&dialog, ForwardField::Name, "web-2");
    harness.click("forward-start".into());

    assert!(!dialog_open(&mut harness));
    let restarted = services.forwards.lock().unwrap()[1].request.clone();
    assert_eq!(
        restarted,
        pod_request("web-2", local_port),
        "the same port is used"
    );
    let listed = harness.forwards();
    assert_eq!(listed.len(), 1, "the failed forward was replaced");
    assert_eq!(listed[0].0.name, "web-2");
    assert_eq!(listed[0].1, ForwardState::Starting);
}

#[gpui_kit::test]
fn the_status_bar_counts_forwards_and_opens_their_list(cx: &mut TestAppContext) {
    let (mut harness, _) = forwardable(cx);
    harness.start_pod_forward();
    harness.show(&pod_kind());
    assert!(!harness.exists_at(("forward-ports", 0usize)));

    let workspace = harness.workspace.clone();
    let forwards = harness.cx.update(|_, cx| {
        let bar = workspace.read(cx).status_bar().read(cx);
        bar.summary(cx).unwrap().forwards
    });
    assert_eq!(forwards, 1);

    harness.click("status-forwards".into());
    assert!(harness.exists_at(("forward-ports", 0usize)));
}

#[gpui_kit::test]
fn the_rail_opens_the_forward_list(cx: &mut TestAppContext) {
    let (mut harness, _) = forwardable(cx);
    harness.click("rail-forwards".into());
    assert!(harness.exists("no-forwards".into()));
}

// Column widths

const NAME: usize = 1;
const NAMESPACE: usize = 2;
const STATUS: usize = 3;
const NODE: usize = 4;
const IP: usize = 5;
const CREATED: usize = 6;
const ACTIONS: usize = 7;
/// The table's cell padding, on both sides together.
const PADDING: f32 = 16.;

fn sized_columns() -> Vec<ColumnContribution> {
    vec![
        ColumnContribution {
            id: "status".into(),
            title: "Status".into(),
            kind: KindRef::new("", "Pod"),
            source: ColumnSource::Status {
                paths: vec![".status.phase".into()],
            },
        },
        path_column("node", "Node", ".spec.nodeName"),
        path_column("ip", "IP", ".status.podIP"),
    ]
}

fn sized_pod(name: &str, namespace: &str, node: &str, ip: &str, phase: &str) -> RawObject {
    raw(
        name,
        Some(namespace),
        json!({
            "metadata": {"creationTimestamp": "2026-11-10T12:34:56Z"},
            "spec": {"nodeName": node},
            "status": {"phase": phase, "podIP": ip},
        }),
    )
}

/// A long pod first, so the first rows always hold it, then a short one.
fn sized_pods() -> Vec<RawObject> {
    vec![
        sized_pod(
            &"long-name-".repeat(7),
            "team-platform-observability",
            &"n".repeat(60),
            "10.100.200.250",
            "CrashLoopBackOff",
        ),
        sized_pod("api", "a", "node-1", "10.0.0.1", "Running"),
    ]
}

fn sized(cx: &mut TestAppContext, pods: Vec<RawObject>) -> (Harness<'_>, Arc<ScriptedSource>) {
    let source = Arc::new(ScriptedSource::default().with("Pod", pods));
    let services = Arc::new(FakeServices::new(
        source.clone() as Arc<dyn WatchSource>,
        contributed(sized_columns()),
    ));
    let mut harness = harness(cx, services, vec![pod_kind()], false);
    harness.show(&pod_kind());
    let browser = harness.browser();
    wait_until(harness.cx, "the listing", |cx| {
        cx.update(|_, cx| browser.read(cx).snapshot().synced)
    });
    (harness, source)
}

fn widths(harness: &mut Harness<'_>) -> Vec<Pixels> {
    let browser = harness.browser();
    harness.cx.update(|_, cx| {
        let table = browser.read(cx).table().read(cx);
        (0..table.delegate().columns_count(cx))
            .map(|col_ix| table.col_width(col_ix).unwrap())
            .collect()
    })
}

/// What column `col_ix` needs to show its header and every row whole, as shown.
fn needed(harness: &mut Harness<'_>, col_ix: usize, status: bool) -> Pixels {
    let browser = harness.browser();
    harness.cx.update(|window, cx| {
        let table = browser.read(cx).table().read(cx);
        let delegate = table.delegate();
        let rows = delegate.rows_count(cx);
        let header = header_width(&delegate.column(col_ix, cx), window, cx);
        let content = (0..rows)
            .map(|row_ix| {
                let text = delegate.display_text(row_ix, col_ix, Utc::now(), cx);
                value_width(&text, status, window, cx)
            })
            .fold(header, Pixels::max);
        (content + px(PADDING)).ceil()
    })
}

fn fit_by_hand(harness: &mut Harness<'_>, col_ix: usize) {
    let browser = harness.browser();
    harness.cx.update(|window, cx| {
        let table = browser.read(cx).table().clone();
        table.update(cx, |table, cx| table.fit_col(col_ix, window, cx));
    });
    harness.cx.run_until_parked();
}

#[gpui_kit::test]
fn an_empty_table_starts_every_column_wide_enough_for_its_role_and_header(cx: &mut TestAppContext) {
    let (mut harness, _) = sized(cx, vec![]);

    let widths = widths(&mut harness);
    let initial = [240., 140., 130., 110., 110., 90.];
    for (col_ix, initial) in (NAME..=CREATED).zip(initial) {
        let header = needed(&mut harness, col_ix, false);
        assert!(
            widths[col_ix] >= px(initial),
            "column {col_ix}: {:?}",
            widths[col_ix]
        );
        assert!(
            widths[col_ix] >= header,
            "column {col_ix}: {:?} < {header:?}",
            widths[col_ix]
        );
    }
}

#[gpui_kit::test]
fn the_first_rows_fit_each_column_up_to_its_cap(cx: &mut TestAppContext) {
    let (mut harness, _) = sized(cx, sized_pods());
    harness.wait_for_rows(2);

    let widths = widths(&mut harness);
    let rem = harness.cx.update(|window, _| f32::from(window.rem_size()));
    for (col_ix, status, min) in [
        (NAMESPACE, false, 80.),
        (STATUS, true, 80.),
        (IP, false, 60.),
        (CREATED, false, 60.),
    ] {
        let mut needed = needed(&mut harness, col_ix, status);
        if col_ix == NAMESPACE {
            // The filter button and the gap before it.
            needed += px(rem * (1.25 + 0.25));
        }
        let fitted = needed.max(px(min));
        assert!(
            widths[col_ix] >= needed && widths[col_ix] <= fitted + px(1.),
            "column {col_ix}: {:?}, needs {needed:?}",
            widths[col_ix]
        );
    }
    // Wider than their caps, so they stop there.
    assert_eq!(widths[NAME], px(480.));
    assert_eq!(widths[NODE], px(320.));
    // The checkbox keeps its width, and the actions column holds exactly five
    // 1.25 rem buttons and five 0.25 rem gaps.
    assert_eq!(widths[0], px(40.));
    assert_eq!(widths[ACTIONS], px(rem * (5. * 1.25 + 5. * 0.25)));
}

#[gpui_kit::test]
fn later_rows_do_not_move_columns(cx: &mut TestAppContext) {
    let (mut harness, source) = sized(cx, sized_pods());
    harness.wait_for_rows(2);
    let before = widths(&mut harness);

    source.send(WatchEvent::Applied(sized_pod(
        "late",
        "a-namespace-much-longer-than-any-before",
        "node-2",
        "10.0.0.2",
        "Pending",
    )));
    harness.wait_for_rows(3);

    assert_eq!(widths(&mut harness), before);
}

#[gpui_kit::test]
fn fitting_by_hand_goes_past_the_cap(cx: &mut TestAppContext) {
    let (mut harness, _) = sized(cx, sized_pods());
    harness.wait_for_rows(2);

    fit_by_hand(&mut harness, NAME);

    let needed = needed(&mut harness, NAME, false);
    assert!(needed > px(480.), "{needed:?}");
    assert!(widths(&mut harness)[NAME] >= needed);
}

#[gpui_kit::test]
fn fitting_ten_thousand_rows_stays_within_a_frame(cx: &mut TestAppContext) {
    let mut harness = ten_thousand_pods(cx, pod_columns());
    let columns = harness.cells(0).0.len();

    let started = std::time::Instant::now();
    for col_ix in NAME..=columns {
        fit_by_hand(&mut harness, col_ix);
    }

    assert!(
        started.elapsed() < Duration::from_millis(500),
        "fitting took {:?}",
        started.elapsed()
    );
}

fn computed_pods(cx: &mut TestAppContext) -> (Harness<'_>, Arc<FakeServices>) {
    let source = Arc::new(SyntheticCluster::new(100, None));
    let services = Arc::new(FakeServices::new(
        source,
        contributed(vec![computed_column()]),
    ));
    services.stall_extensions();
    let mut harness = harness(cx, services.clone(), vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(100);
    harness.cx.update(|window, cx| window.render_frame(cx));
    harness.cx.run_until_parked();
    (harness, services)
}

fn wait_for_computed(harness: &mut Harness<'_>) {
    let browser = harness.browser();
    wait_until(harness.cx, "the computed cell", |cx| {
        cx.update(|_, cx| {
            let table = browser.read(cx).table().read(cx);
            table.dump_range(0..1, cx).1[0]
                .iter()
                .nth_back(1)
                .unwrap()
                .starts_with("computed ")
        })
    });
    harness.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_computed_column_fits_its_first_values_alone(cx: &mut TestAppContext) {
    let (mut harness, services) = computed_pods(cx);
    let before = widths(&mut harness);
    // The last column before the actions.
    let computed = before.len() - 2;

    services.release_extensions();
    wait_for_computed(&mut harness);

    let after = widths(&mut harness);
    let needed = needed(&mut harness, computed, false);
    assert!(
        after[computed] >= needed.min(px(320.)),
        "{:?} < {needed:?}",
        after[computed]
    );
    assert_ne!(after[computed], before[computed]);
    assert_eq!(after[..computed], before[..computed]);
}

#[gpui_kit::test]
fn a_column_the_user_sized_keeps_its_width(cx: &mut TestAppContext) {
    let (mut harness, services) = computed_pods(cx);
    let computed = widths(&mut harness).len() - 2;
    fit_by_hand(&mut harness, computed);
    let chosen = widths(&mut harness)[computed];

    services.release_extensions();
    wait_for_computed(&mut harness);

    assert_eq!(widths(&mut harness)[computed], chosen);
}

// Ages

fn aged_pod(name: &str, created: &str) -> RawObject {
    raw(
        name,
        Some("a"),
        json!({
            "metadata": {"creationTimestamp": created},
            "status": {"phase": "Running"},
        }),
    )
}

fn created_ago(elapsed: TimeDelta) -> String {
    (Utc::now() - elapsed).to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn row_named(harness: &mut Harness<'_>, name: &str) -> usize {
    let browser = harness.browser();
    harness.cx.update(|_, cx| {
        let rows = &browser.read(cx).snapshot().rows;
        rows.iter().position(|row| &*row.name == name).unwrap()
    })
}

#[gpui_kit::test]
fn a_created_cell_shows_its_age_and_keeps_the_exact_value(cx: &mut TestAppContext) {
    let created = created_ago(TimeDelta::days(3) + TimeDelta::hours(4) + TimeDelta::minutes(30));
    let pods = vec![aged_pod("old", &created), aged_pod("odd", "not a time")];
    let (mut harness, _) = sized(cx, pods);
    harness.wait_for_rows(2);
    let (old, odd) = (
        row_named(&mut harness, "old"),
        row_named(&mut harness, "odd"),
    );

    let browser = harness.browser();
    let (shown, shown_odd, copied) = harness.cx.update(|_, cx| {
        let table = browser.read(cx).table().read(cx);
        let delegate = table.delegate();
        (
            delegate.display_text(old, CREATED, Utc::now(), cx),
            delegate.display_text(odd, CREATED, Utc::now(), cx),
            table.dump_range(old..old + 1, cx).1[0][CREATED].clone(),
        )
    });

    assert_eq!(shown, "3d4h");
    assert_eq!(copied, created);
    assert_eq!(shown_odd, "not a time");
    assert!(harness.exists(format!("age-{old}:{CREATED}")));
    assert!(!harness.exists(format!("age-{odd}:{CREATED}")));
}

#[gpui_kit::test]
fn a_created_cell_fades_to_the_text_color_on_any_kind(cx: &mut TestAppContext) {
    let deployment = |name: &str, elapsed| {
        let created = created_ago(elapsed);
        raw(
            name,
            Some("shop"),
            json!({"metadata": {"creationTimestamp": created}}),
        )
    };
    let deployments = vec![
        deployment("new", TimeDelta::seconds(5)),
        deployment("recent", TimeDelta::hours(1)),
        deployment("old", TimeDelta::days(3)),
    ];
    let source = Arc::new(ScriptedSource::default().with("Deployment", deployments));
    let services = Arc::new(FakeServices::new(
        source as Arc<dyn WatchSource>,
        ContributionSet::default(),
    ));
    let mut harness = harness(cx, services, vec![deployment_kind()], false);
    harness.show(&deployment_kind());
    harness.wait_for_rows(3);
    let rows = ["new", "recent", "old"].map(|name| row_named(&mut harness, name));

    let browser = harness.browser();
    let created = NAMESPACE + 1;
    let (colors, theme) = harness.cx.update(|_, cx| {
        let delegate = browser.read(cx).table().read(cx).delegate();
        let colors = rows.map(|row| {
            delegate
                .created_color(row, created, Utc::now(), cx)
                .unwrap()
        });
        (colors, (cx.theme().info, cx.theme().foreground))
    });

    let hex = |color: Hsla| color.to_hex();
    assert_eq!(hex(colors[0]), hex(theme.0));
    assert_eq!(hex(colors[2]), hex(theme.1));
    assert!(![hex(theme.0), hex(theme.1)].contains(&hex(colors[1])));
}
#[gpui_kit::test]
fn ages_are_redrawn_every_second_with_no_change_from_the_cluster(cx: &mut TestAppContext) {
    let pods = vec![aged_pod("young", &created_ago(TimeDelta::seconds(5)))];
    let (mut harness, _) = sized(cx, pods);
    harness.wait_for_rows(1);
    let browser = harness.browser();
    let table = harness.cx.update(|_, cx| browser.read(cx).table().clone());
    let redraws = Arc::new(Mutex::new(0));
    let counted = redraws.clone();
    let _observing = harness
        .cx
        .update(|_, cx| cx.observe(&table, move |_, _| *counted.lock().unwrap() += 1));

    for _ in 0..60 {
        harness.cx.executor().advance_clock(Duration::from_secs(1));
        harness.cx.run_until_parked();
    }

    assert!(
        *redraws.lock().unwrap() >= 60,
        "{}",
        redraws.lock().unwrap()
    );
}

#[gpui_kit::test]
fn sorting_by_created_ascending_puts_the_youngest_first(cx: &mut TestAppContext) {
    let pods = vec![
        aged_pod("older", &created_ago(TimeDelta::days(2))),
        aged_pod("newer", &created_ago(TimeDelta::hours(1))),
        aged_pod("middle", &created_ago(TimeDelta::hours(5))),
    ];
    let (mut harness, _) = sized(cx, pods);
    harness.wait_for_rows(3);

    // The first click sorts descending, the second ascending.
    for _ in 0..2 {
        harness.cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(("icon-sort", CREATED), cx);
        });
        harness.cx.run_until_parked();
    }

    let browser = harness.browser();
    wait_until(harness.cx, "the youngest first", |cx| {
        cx.update(|_, cx| {
            let rows = &browser.read(cx).snapshot().rows;
            let names: Vec<&str> = rows.iter().map(|row| &*row.name).collect();
            names == ["newer", "middle", "older"]
        })
    });
}

#[gpui_kit::test]
fn the_actions_column_holds_its_buttons_after_a_small_gap(cx: &mut TestAppContext) {
    let (mut harness, _) = sized(cx, sized_pods());
    harness.wait_for_rows(2);

    let bounds = |id: ElementId, harness: &mut Harness<'_>| {
        harness.cx.update(|window, cx| {
            window.render_frame(cx);
            window.find(id).bounds()
        })
    };
    let column = bounds(("col-header", ACTIONS).into(), &mut harness);
    let logs = bounds(("row-logs", 0usize).into(), &mut harness);
    let delete = bounds(("row-delete", 0usize).into(), &mut harness);

    let (before, after) = (logs.left() - column.left(), column.right() - delete.right());
    let gap = harness.cx.update(|window, _| window.rem_size() * 0.25);
    assert!(
        (before - gap).abs() <= px(1.),
        "{before:?} before the first button"
    );
    assert!(after.abs() <= px(1.), "{after:?} after the last button");
}

#[gpui_kit::test]
fn the_table_scrollbar_covers_no_action_and_moves_the_rows(cx: &mut TestAppContext) {
    let mut harness = ten_thousand_pods(cx, pod_columns());
    let (scrollbar, delete) = harness.cx.update(|window, cx| {
        window.render_frame(cx);
        (
            window.find("table-scrollbar").bounds(),
            window.find(("row-delete", 0usize)).bounds(),
        )
    });
    assert!(
        scrollbar.left() >= delete.right(),
        "{scrollbar:?} covers {delete:?}"
    );

    let browser = harness.browser();
    let offset = |harness: &mut Harness<'_>| {
        harness.cx.update(|_, cx| {
            let table = browser.read(cx).table().read(cx);
            table
                .vertical_scroll_handle
                .0
                .borrow()
                .base_handle
                .offset()
                .y
        })
    };
    assert_eq!(offset(&mut harness), px(0.));
    harness.cx.update(|window, cx| {
        let delta = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-500.)));
        window.scroll(cell(0, 1), delta, cx);
    });
    harness.cx.run_until_parked();
    let scrolled = offset(&mut harness);
    assert!(scrolled < px(0.), "{scrolled:?}");

    let top = gpui_kit::point(scrollbar.center().x, scrollbar.top() + px(10.));
    harness
        .cx
        .update(|window, cx| window.drag(top, scrollbar.center(), cx));
    harness.cx.run_until_parked();
    let dragged = offset(&mut harness);
    assert!(dragged < scrolled, "{dragged:?}");
}

// Status bar

#[gpui_kit::test]
fn a_connected_list_view_leaves_its_state_to_the_status_bar(cx: &mut TestAppContext) {
    let (mut harness, _) = sized(cx, sized_pods());
    harness.wait_for_rows(2);

    assert!(!harness.exists("tab-state".into()));
    assert!(!harness.exists("tab-connect".into()));
    assert!(harness.exists("status-state".into()));
}

#[gpui_kit::test]
fn a_disconnected_list_view_still_offers_to_connect(cx: &mut TestAppContext) {
    let (mut harness, _) = sized(cx, sized_pods());
    harness.wait_for_rows(2);

    let mut status = connected(CONTEXT, vec![pod_kind()]);
    status.state = ConnectionState::Disconnected;
    harness.state.send_replace(state(status));
    let model = harness.model.clone();
    wait_until(harness.cx, "the disconnection", |cx| {
        cx.update(|_, cx| model.read(cx).connection(CONTEXT) == ConnectionState::Disconnected)
    });

    assert!(harness.exists("tab-connect".into()));
    assert!(!harness.exists("tab-state".into()));
}

// Pod health

const CONTAINERS: usize = 4;
const RESTARTS: usize = 5;

/// A pod whose containers have these specs and statuses, named `app-0` onward.
fn pod_of(name: &str, containers: &[(Value, Value)]) -> RawObject {
    let named = |index: usize, value: &Value| {
        let mut value = value.clone();
        value["name"] = json!(format!("app-{index}"));
        value
    };
    let specs: Vec<Value> = (0..)
        .zip(containers)
        .map(|(index, (spec, _))| named(index, spec))
        .collect();
    let statuses: Vec<Value> = (0..)
        .zip(containers)
        .map(|(index, (_, status))| named(index, status))
        .collect();
    raw(
        name,
        Some("shop"),
        json!({
            "metadata": {"name": name, "uid": format!("uid-{name}")},
            "spec": {"containers": specs},
            "status": {"phase": "Running", "containerStatuses": statuses},
        }),
    )
}

fn running(ready: bool) -> (Value, Value) {
    (
        json!({"readinessProbe": {}}),
        json!({"ready": ready, "started": true, "state": {"running": {}}}),
    )
}

fn exited(code: i64) -> (Value, Value) {
    (
        json!({}),
        json!({"state": {"terminated": {"reason": "Error", "exitCode": code}}}),
    )
}

/// The pods, sorted by name.
fn pods(cx: &mut TestAppContext, pods: Vec<RawObject>) -> Harness<'_> {
    let count = pods.len();
    let services = Arc::new(FakeServices::new(
        Arc::new(ScriptedSource::default().with("Pod", pods.clone())),
        contributed(pod_columns()),
    ));
    for pod in pods {
        services.add_object(&pod_kind(), Some("shop"), pod.data);
    }
    let mut harness = harness(cx, services, vec![pod_kind()], false);
    harness.open_kind(&pod_kind());
    harness.wait_for_rows(count);
    harness
}

impl Harness<'_> {
    fn tone(&mut self, row: usize, column: usize) -> Option<Tone> {
        let browser = self.browser();
        self.cx.update(|_, cx| {
            let table = browser.read(cx).table().read(cx);
            table.delegate().cell_tone(row, column)
        })
    }

    fn row_cell(&mut self, row: usize, column: usize) -> Cell {
        let browser = self.browser();
        self.cx.update(|_, cx| {
            // After the checkbox, name, and namespace columns.
            browser.read(cx).snapshot().rows[row].cells[column - 3].clone()
        })
    }

    fn squares(&mut self, row: usize) -> (Vec<Tone>, Option<(usize, Tone)>) {
        match self.row_cell(row, CONTAINERS) {
            Cell::Containers(containers) => squares(&containers),
            other => panic!("{other:?}"),
        }
    }
}

#[gpui_kit::test]
fn a_pod_status_keeps_its_text_and_takes_the_color_of_its_worst_problem(cx: &mut TestAppContext) {
    let mut harness = pods(
        cx,
        vec![
            pod_of("a-healthy", &[running(true)]),
            pod_of("b-unready", &[running(true), running(false)]),
            pod_of("c-exited", &[running(false), exited(2)]),
        ],
    );

    let expected = [Tone::Success, Tone::Warning, Tone::Danger];
    for (row, tone) in expected.into_iter().enumerate() {
        assert_eq!(harness.cells(3).1[row][2], "Running");
        assert_eq!(harness.tone(row, STATUS), Some(tone), "row {row}");
    }
    assert!(!harness.exists(format!("issues-0:{STATUS}")));
    assert!(harness.exists(format!("issues-1:{STATUS}")));
    assert_eq!(
        issues_text(&harness.row_cell(1, STATUS)).as_deref(),
        Some("app-1: readiness probe is not passing")
    );
    assert_eq!(
        issues_text(&harness.row_cell(2, STATUS)).as_deref(),
        Some("app-1: ended with exit code 2 — Error\napp-0: readiness probe is not passing")
    );
}

#[gpui_kit::test]
fn a_containers_cell_shows_a_square_each_and_copies_the_ready_count(cx: &mut TestAppContext) {
    let waiting = (
        json!({}),
        json!({"state": {"waiting": {"reason": "ImagePullBackOff"}}}),
    );
    let mut many: Vec<_> = (0..12).map(|_| running(true)).collect();
    many.push(exited(1));
    let mut harness = pods(
        cx,
        vec![
            pod_of("a-pair", &[running(true), waiting]),
            pod_of("b-many", &many),
        ],
    );

    assert_eq!(harness.cells(2).1[0][3], "1/2");
    assert_eq!(
        harness.squares(0),
        (vec![Tone::Success, Tone::Danger], None)
    );
    assert_eq!(
        harness.squares(1),
        (vec![Tone::Success; 10], Some((3, Tone::Danger)))
    );
    assert!(harness.exists("container-0:1".into()));
    assert!(!harness.exists("containers-hidden-0".into()));
    assert!(harness.exists("containers-hidden-1".into()));
    let Cell::Containers(containers) = harness.row_cell(0, CONTAINERS) else {
        panic!("a containers cell");
    };
    assert_eq!(
        containers_text(&containers),
        "app-0: Ready\napp-1: Waiting — ImagePullBackOff"
    );
}

#[gpui_kit::test]
fn a_fitted_containers_column_cuts_off_no_square(cx: &mut TestAppContext) {
    let of = |name: &str, count: usize| pod_of(name, &vec![running(true); count]);
    let harness = pods(cx, vec![of("a", 1), of("b", 2), of("c", 5)]);

    let (column, last) = harness.cx.update(|window, cx| {
        window.render_frame(cx);
        (
            window.find(("col-header", CONTAINERS)).bounds(),
            window.find("container-2:4").bounds(),
        )
    });

    assert!(
        last.right() <= column.right() - px(PADDING / 2.),
        "{last:?} in {column:?}"
    );
}

#[gpui_kit::test]
fn a_recent_restart_shows_its_age_and_an_old_one_does_not(cx: &mut TestAppContext) {
    let restarted = |ago: TimeDelta| {
        (
            json!({}),
            json!({"ready": true, "restartCount": 3, "state": {"running": {}}, "lastState":
                {"terminated": {"reason": "OOMKilled", "exitCode": 137, "finishedAt": created_ago(ago)}}}),
        )
    };
    // From ten minutes on, an age has no seconds, so a slow test cannot change it.
    let recent = TimeDelta::minutes(20) + TimeDelta::seconds(5);
    let mut harness = pods(
        cx,
        vec![
            pod_of("a-recent", &[restarted(recent)]),
            pod_of("b-old", &[restarted(TimeDelta::days(2))]),
        ],
    );

    let browser = harness.browser();
    let shown = |row: usize, harness: &mut Harness<'_>| {
        harness.cx.update(|_, cx| {
            let table = browser.read(cx).table().read(cx);
            table.delegate().display_text(row, RESTARTS, Utc::now(), cx)
        })
    };
    assert_eq!(shown(0, &mut harness), "3 (20m)");
    assert_eq!(shown(1, &mut harness), "3");
    assert_eq!(harness.tone(0, RESTARTS), Some(Tone::Warning));
    assert_eq!(harness.tone(1, RESTARTS), None);
    let copied = harness.cells(2).1;
    assert_eq!((&*copied[0][4], &*copied[1][4]), ("3", "3"));
    assert!(harness.exists(format!("restarts-1:{RESTARTS}")));
}

#[gpui_kit::test]
fn the_panel_lists_every_container_of_a_pod(cx: &mut TestAppContext) {
    let object = json!({
        "metadata": {"name": "web", "uid": "uid-web"},
        "spec": {
            "initContainers": [{"name": "setup"}],
            "containers": [{"name": "app"}],
        },
        "status": {
            "phase": "Running",
            "initContainerStatuses": [{"name": "setup", "ready": true, "restartCount": 0,
                "state": {"terminated": {"reason": "Completed", "exitCode": 0}}}],
            "containerStatuses": [{"name": "app", "ready": true, "restartCount": 4,
                "state": {"running": {}},
                "lastState": {"terminated": {"reason": "OOMKilled", "exitCode": 137,
                    "finishedAt": "2026-01-01T00:00:00Z"}}}],
        },
    });
    let mut harness = detailed(cx, object, pod_kind());

    let detail = harness.detail().unwrap();
    let containers = harness.cx.update(|_, cx| detail.read(cx).containers());
    let (setup, app) = (&containers[0], &containers[1]);
    assert_eq!((&*setup.name, setup.kind), ("setup", ContainerKind::Init));
    assert_eq!(setup.health, Health::Neutral);
    assert_eq!((&*app.name, app.kind), ("app", ContainerKind::Regular));
    assert_eq!(state_text(app.state, app.health), "Running");
    assert_eq!(app.restarts, 4);
    assert_eq!(
        termination_text(app.last.as_ref().unwrap()),
        "Last ended: OOMKilled, exit code 137, 2026-01-01T00:00:00Z"
    );
    for index in 0..2usize {
        assert!(harness.exists_at(("detail-container", index)));
    }
    assert!(!harness.exists_at(("detail-container", 2usize)));
}

#[gpui_kit::test]
fn the_panel_of_another_kind_has_no_containers(cx: &mut TestAppContext) {
    let mut harness = detailed_kind(cx, deployment_kind());
    assert!(!harness.exists("detail-containers".into()));
}

// Nodes

fn node_contributions() -> ContributionSet {
    let column = |title: &str, source| ColumnContribution {
        id: title.to_lowercase(),
        title: title.into(),
        kind: KindRef::new("", "Node"),
        source,
    };
    let quantity = |path: &str| ColumnSource::Quantity { path: path.into() };
    ContributionSet {
        version: 1,
        extensions: vec![(
            "builtin".to_owned(),
            Contributions {
                columns: vec![
                    column("Status", ColumnSource::NodeStatus),
                    column("CPU", quantity(".status.capacity.cpu")),
                    column("Memory", quantity(".status.capacity.memory")),
                ],
                ..Default::default()
            },
        )],
        ..ContributionSet::default()
    }
}

/// After the checkbox and the name.
const NODE_STATUS: usize = 2;
const NODE_CPU: usize = 3;
const NODE_MEMORY: usize = 4;

fn node(name: &str, cordoned: bool, pressure: bool) -> Value {
    json!({
        "metadata": {"name": name, "uid": name},
        "spec": {"unschedulable": cordoned},
        "status": {
            "conditions": [
                {"type": "MemoryPressure", "status": if pressure { "True" } else { "False" }, "message": "low"},
                {"type": "Ready", "status": "True"},
            ],
            "capacity": {"cpu": "8", "memory": "32617988Ki"},
        },
    })
}

/// `n1` is healthy, and `n2` is cordoned and under memory pressure.
fn nodes(cx: &mut TestAppContext, protected: bool) -> (Harness<'_>, Arc<FakeServices>) {
    let objects = [node("n1", false, false), node("n2", true, true)];
    let rows = objects
        .iter()
        .map(|object| {
            let name = object["metadata"]["name"].as_str().unwrap();
            raw(name, None, object.clone())
        })
        .collect();
    let source = Arc::new(ScriptedSource::default().with("Node", rows));
    let services = Arc::new(FakeServices::new(
        source as Arc<dyn WatchSource>,
        node_contributions(),
    ));
    for object in objects {
        services.add_object(&node_kind(), None, object);
    }
    let mut harness = harness(cx, services.clone(), vec![node_kind()], protected);
    harness.open_kind(&node_kind());
    harness.wait_for_rows(2);
    harness.update_browser(|browser, cx| {
        browser.set_sort(Some((SortKey::Name, SortDirection::Ascending)), cx);
    });
    let browser = harness.browser();
    harness.wait_for_names(&browser, &["n1", "n2"]);
    (harness, services)
}

fn drained(services: &FakeServices) -> Vec<(String, DrainOptions)> {
    services
        .drains
        .lock()
        .unwrap()
        .iter()
        .map(|(target, options, _)| (target.name.clone(), *options))
        .collect()
}

fn publish(harness: &mut Harness<'_>, services: &FakeServices, status: DrainStatus) {
    let feed = services.drains.lock().unwrap().last().unwrap().2.clone();
    feed.send_replace(status);
    harness.cx.run_until_parked();
}

fn finished(result: Result<(), DrainError>) -> DrainStatus {
    DrainStatus {
        result: Some(result),
        ..DrainStatus::default()
    }
}

#[gpui_kit::test]
fn a_node_status_shows_its_problems_in_the_table_and_the_panel(cx: &mut TestAppContext) {
    let (mut harness, _) = nodes(cx, false);
    let rows = harness.cells(2).1;
    assert_eq!(rows[0][1], "Ready");
    assert_eq!(rows[1][1], "Ready, SchedulingDisabled");
    assert_eq!(harness.tone(0, NODE_STATUS), Some(Tone::Success));
    assert_eq!(harness.tone(1, NODE_STATUS), Some(Tone::Danger));
    assert!(!harness.exists(format!("issues-0:{NODE_STATUS}")));
    assert!(harness.exists(format!("issues-1:{NODE_STATUS}")));
    let browser = harness.browser();
    let issues = harness
        .cx
        .update(|_, cx| issues_text(&browser.read(cx).snapshot().rows[1].cells[0]));
    assert_eq!(
        issues.as_deref(),
        Some("MemoryPressure — low\nCordoned, so it accepts no new pods")
    );

    harness.open_object(target(node_kind(), None, "n2"));
    let detail = harness.detail().unwrap();
    let (status, tone) = harness.cx.update(|_, cx| {
        let detail = detail.read(cx);
        (
            detail.status().map(|status| status.into_owned()),
            detail.status_tone(),
        )
    });
    assert_eq!(status.as_deref(), Some("Ready, SchedulingDisabled"));
    assert_eq!(tone, Some(Tone::Danger));
}

#[gpui_kit::test]
fn memory_is_readable_and_copies_as_received(cx: &mut TestAppContext) {
    let (mut harness, _) = nodes(cx, false);
    let browser = harness.browser();
    let shown = harness.cx.update(|_, cx| {
        let table = browser.read(cx).table().read(cx);
        table
            .delegate()
            .display_text(0, NODE_MEMORY, Utc::now(), cx)
    });
    assert_eq!(shown, "31.1Gi");
    assert_eq!(harness.cells(1).1[0][2..4], ["8", "32617988Ki"]);
    assert!(harness.exists(format!("quantity-0:{NODE_MEMORY}")));
    assert!(!harness.exists(format!("quantity-0:{NODE_CPU}")));
}

#[gpui_kit::test]
fn nodes_offer_cordon_or_uncordon_by_their_state(cx: &mut TestAppContext) {
    let (mut harness, _) = nodes(cx, false);
    assert!(harness.exists_at(("row-cordon", 0usize)));
    assert!(!harness.exists_at(("row-uncordon", 0usize)));
    assert!(harness.exists_at(("row-uncordon", 1usize)));
    assert!(!harness.exists_at(("row-cordon", 1usize)));
    assert!(harness.exists_at(("row-drain", 1usize)));

    harness.click("select-all".into());
    for id in ["cordon-checked", "uncordon-checked", "drain-checked"] {
        assert!(harness.exists(id.into()), "{id}");
    }

    harness.open_object(target(node_kind(), None, "n2"));
    assert!(harness.exists("uncordon-object".into()));
    assert!(harness.exists("drain-object".into()));
    assert!(!harness.exists("cordon-object".into()));
}

#[gpui_kit::test]
fn pods_offer_no_node_actions(cx: &mut TestAppContext) {
    let (mut harness, _, _) = few_pods(cx, 1, false);
    assert!(!harness.exists_at(("row-cordon", 0usize)));
    assert!(!harness.exists_at(("row-drain", 0usize)));
}

#[gpui_kit::test]
fn cordoning_waits_for_a_click_and_refreshes_the_panel(cx: &mut TestAppContext) {
    let (mut harness, services) = nodes(cx, false);
    harness.open_object(target(node_kind(), None, "n1"));
    harness.click("cordon-object".into());
    assert!(services.cordoned.lock().unwrap().is_empty());

    services.objects.lock().unwrap().clear();
    services.add_object(&node_kind(), None, node("n1", true, false));
    harness.click("object-confirm".into());

    assert_eq!(sorted_names(&services.cordoned), ["n1"]);
    assert!(!dialog_open(&mut harness));
    assert!(harness.exists("uncordon-object".into()));
}

#[gpui_kit::test]
fn draining_on_a_protected_cluster_needs_the_nodes_name(cx: &mut TestAppContext) {
    let (mut harness, _) = nodes(cx, true);
    harness.click_at(("row-drain", 0usize));
    assert!(!harness.exists("object-confirm".into()));
    type_name(&mut harness, "n1");
    assert!(harness.exists("object-confirm".into()));
}

#[gpui_kit::test]
fn nodes_drain_one_after_another(cx: &mut TestAppContext) {
    let (mut harness, services) = nodes(cx, false);
    harness.click("select-all".into());
    harness.click("drain-checked".into());
    assert!(services.drains.lock().unwrap().is_empty());
    harness.click("object-confirm".into());
    let started = |services: &FakeServices| services.drains.lock().unwrap().len();
    assert_eq!(started(&services), 1);

    publish(
        &mut harness,
        &services,
        DrainStatus {
            gone: 7,
            total: 12,
            blocked: vec![BlockedPod {
                pod: "ns/web".into(),
                reason: "over budget".into(),
            }],
            result: None,
        },
    );
    assert!(harness.exists("drain-progress".into()));
    assert!(harness.exists_at(("drain-blocked", 0usize)));
    assert_eq!(started(&services), 1);

    publish(&mut harness, &services, finished(Ok(())));
    assert_eq!(started(&services), 2);
    assert!(!harness.exists_at(("drain-blocked", 0usize)));
    publish(&mut harness, &services, finished(Ok(())));

    assert!(!dialog_open(&mut harness));
    assert_eq!(harness.checked().len(), 2);
}

#[gpui_kit::test]
fn a_refused_drain_is_retried_with_what_the_user_allows(cx: &mut TestAppContext) {
    let (mut harness, services) = nodes(cx, false);
    harness.click_at(("row-drain", 0usize));
    harness.click("object-confirm".into());
    let refusal = Refusal {
        unmanaged: vec!["ns/alone".into()],
        ..Refusal::default()
    };
    publish(
        &mut harness,
        &services,
        finished(Err(DrainError::Refused(refusal))),
    );
    assert!(harness.exists("object-error".into()));

    harness.click("drain-unmanaged".into());
    harness.click("object-confirm".into());

    let allowed = DrainOptions {
        unmanaged: true,
        local_data: false,
    };
    assert_eq!(
        drained(&services),
        [
            ("n1".to_owned(), DrainOptions::default()),
            ("n1".to_owned(), allowed)
        ]
    );
}

#[gpui_kit::test]
fn cancelling_a_drain_stops_it_and_refreshes_the_panel(cx: &mut TestAppContext) {
    let (mut harness, services) = nodes(cx, false);
    harness.open_object(target(node_kind(), None, "n1"));
    harness.click("drain-object".into());
    harness.click("object-confirm".into());
    assert!(!services.drains.lock().unwrap()[0].2.is_closed());

    services.objects.lock().unwrap().clear();
    services.add_object(&node_kind(), None, node("n1", true, false));
    harness.click("object-cancel".into());

    assert!(services.drains.lock().unwrap()[0].2.is_closed());
    assert!(!dialog_open(&mut harness));
    assert!(harness.exists("uncordon-object".into()));
}

#[gpui_kit::test]
fn the_right_click_menu_offers_uncordon_on_a_cordoned_node(cx: &mut TestAppContext) {
    let (mut harness, services) = nodes(cx, false);
    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(cell(1, 1), cx);
    });
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(ElementId::Integer(0), cx);
    });
    harness.cx.run_until_parked();

    harness.click("object-confirm".into());
    assert_eq!(sorted_names(&services.uncordoned), ["n2"]);
    assert!(services.cordoned.lock().unwrap().is_empty());
}
