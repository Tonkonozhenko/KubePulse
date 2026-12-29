//! A tab bound to one cluster for its whole lifetime. Tabs hold no connection,
//! so they survive disconnection and offer a connect action. A preview tab stays
//! open only until the next kind replaces it.

use std::sync::Arc;

use gpui_kit::{
    component::{
        Icon, Sizable as _,
        dock::{self, PanelEvent},
    },
    prelude::FluentBuilder as _,
    *,
};
use kubepulse_cluster::{ObjectTarget, ResourceKind};
use kubepulse_extension_api::KindRef;

use rust_i18n::t;

use crate::{
    cluster_model::{ClusterModel, can_connect},
    columns::{columns_for, is_node, kind_icon, kind_ref, kind_title},
    detail::{DetailEvent, DetailView},
    forward_dialog::ForwardDialog,
    icons::view_glyph,
    identity::ClusterKey,
    object_dialog::{ObjectDialog, Operation},
    resource_browser::{BrowserEvent, ResourceBrowser},
    services::{ClusterServices, SharedServices},
    shell_state::{SharedShellState, ShellState, TabSummary, close_button, close_on_middle_click},
    tab_connection::{Notes, activate_tab, connection_notes},
};

pub const PANEL_NAME: &str = "ClusterTab";

const DETAIL_WIDTH: f32 = 420.;

/// The same plural can be served by two groups, so the group is part of it.
pub fn kind_element_id(kind: &ResourceKind) -> String {
    if kind.group.is_empty() {
        format!("kind-{}", kind.plural)
    } else {
        format!("kind-{}.{}", kind.plural, kind.group)
    }
}

pub struct ClusterTab {
    key: ClusterKey,
    kind: Option<KindRef>,
    pinned: bool,
    model: Entity<ClusterModel>,
    shell: Entity<ShellState>,
    services: Arc<dyn ClusterServices>,
    browser: Option<Entity<ResourceBrowser>>,
    detail: Option<Entity<DetailView>>,
    object_dialog: WeakEntity<ObjectDialog>,
    forward_dialog: WeakEntity<ForwardDialog>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl ClusterTab {
    pub fn new(
        key: ClusterKey,
        kind: Option<KindRef>,
        pinned: bool,
        model: Entity<ClusterModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let services = cx.global::<SharedServices>().0.clone();
        let shell = cx.global::<SharedShellState>().0.clone();
        let subscription = cx.observe_in(&model, window, |this, _, window, cx| {
            this.sync_with_connection(window, cx);
            cx.notify();
        });
        Self {
            key,
            kind,
            pinned,
            model,
            shell,
            services,
            browser: None,
            detail: None,
            object_dialog: WeakEntity::new_invalid(),
            forward_dialog: WeakEntity::new_invalid(),
            focus: cx.focus_handle(),
            _subscriptions: vec![subscription],
        }
    }

    pub fn key(&self) -> &ClusterKey {
        &self.key
    }

    pub fn browser(&self) -> Option<&Entity<ResourceBrowser>> {
        self.browser.as_ref()
    }

    pub fn detail(&self) -> Option<&Entity<DetailView>> {
        self.detail.as_ref()
    }

    pub fn forward_dialog(&self) -> Option<Entity<ForwardDialog>> {
        self.forward_dialog.upgrade()
    }

    pub fn object_dialog(&self) -> Option<Entity<ObjectDialog>> {
        self.object_dialog.upgrade()
    }

    pub fn pinned(&self) -> bool {
        self.pinned
    }

    pub fn pin(&mut self, cx: &mut Context<Self>) {
        self.pinned = true;
        self.publish(cx);
        cx.notify();
    }

    fn summary(&self, cx: &Context<Self>) -> TabSummary {
        TabSummary {
            id: cx.entity_id(),
            key: self.key.clone(),
            kind: self.kind.clone(),
            pinned: self.pinned,
        }
    }

    fn publish(&self, cx: &mut Context<Self>) {
        let summary = self.summary(cx);
        self.shell
            .update(cx, |shell, cx| shell.update_tab(summary, cx));
    }

    pub fn activate(&self, cx: &mut Context<Self>) {
        activate_tab(cx.entity_id(), &self.key, &self.model, &self.shell, cx);
    }

    /// Opens the remembered kind once connected, and drops cluster data once the
    /// connection ends. A degraded cluster keeps its data, shown as stale.
    fn sync_with_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        if can_connect(&model.connection(&self.key.context)) {
            self.browser = None;
            self.detail = None;
            return;
        }
        let served = model
            .status(&self.key.context)
            .map(|status| status.resources.clone());
        let (Some(wanted), Some(served)) = (self.kind.clone(), served) else {
            return;
        };
        let Some(kind) = served.iter().find(|kind| kind_ref(kind) == wanted).cloned() else {
            return;
        };
        match self.browser.clone() {
            None => self.open_kind(kind, window, cx),
            // A custom resource's columns can arrive after its table opened.
            Some(browser) if browser.read(cx).kind().printer_columns != kind.printer_columns => {
                let columns = columns_for(&kind, &self.services.contributions());
                browser.update(cx, |browser, cx| {
                    browser.set_kind(kind, columns, window, cx);
                });
            }
            Some(_) => {}
        }
    }

    pub fn open_kind(&mut self, kind: ResourceKind, window: &mut Window, cx: &mut Context<Self>) {
        let columns = columns_for(&kind, &self.services.contributions());
        self.kind = Some(kind_ref(&kind));
        self.detail = None;
        let (model, services) = (self.model.clone(), self.services.clone());
        self.browser = ResourceBrowser::open(&self.key, kind, columns, model, services, window, cx);
        if let Some(browser) = &self.browser {
            let subscription = cx.subscribe_in(
                browser,
                window,
                |this, browser, event, window, cx| match event {
                    BrowserEvent::Open(row) => {
                        let target = ObjectTarget {
                            kind: browser.read(cx).kind().clone(),
                            namespace: row.namespace.as_deref().map(str::to_owned),
                            name: row.name.to_string(),
                        };
                        this.open_object(target, window, cx);
                    }
                    BrowserEvent::Close => this.close_detail(cx),
                    BrowserEvent::Logs(target) => this.open_logs(target.clone(), cx),
                    BrowserEvent::Shell(target) => this.open_shell(target.clone(), cx),
                    BrowserEvent::Forward(target) => {
                        this.open_forward(target.clone(), window, cx);
                    }
                    BrowserEvent::Edit(target) => this.open_editor(target.clone(), cx),
                    BrowserEvent::Confirm(operation, targets) => {
                        this.confirm(*operation, targets.clone(), window, cx);
                    }
                },
            );
            self._subscriptions.push(subscription);
        }
        self.publish(cx);
        cx.notify();
    }

    pub fn open_object(
        &mut self,
        target: ObjectTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (key, model, services) = (self.key.clone(), self.model.clone(), self.services.clone());
        let detail = cx.new(|cx| DetailView::new(key, target, model, services, cx));
        let subscription =
            cx.subscribe_in(&detail, window, |this, _, event, window, cx| match event {
                DetailEvent::OpenOwner(target) => this.open_object(target.clone(), window, cx),
                DetailEvent::Logs(target) => this.open_logs(target.clone(), cx),
                DetailEvent::Shell(target) => this.open_shell(target.clone(), cx),
                DetailEvent::Forward(target) => this.open_forward(target.clone(), window, cx),
                DetailEvent::Edit(target) => this.open_editor(target.clone(), cx),
                DetailEvent::FilterLabel(selector) => this.filter_by_label(selector, window, cx),
                DetailEvent::Confirm(operation, target) => {
                    this.confirm(*operation, vec![target.clone()], window, cx);
                }
                DetailEvent::Close => this.close_detail(cx),
            });
        self._subscriptions.push(subscription);
        self.detail = Some(detail);
        cx.notify();
    }

    fn open_logs(&mut self, target: ObjectTarget, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.shell
            .update(cx, |shell, cx| shell.open_logs(key, target, cx));
    }

    fn open_shell(&mut self, target: ObjectTarget, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.shell
            .update(cx, |shell, cx| shell.open_terminal(key, target, cx));
    }

    fn open_forward(&mut self, target: ObjectTarget, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = ForwardDialog::open(self.key.clone(), target, self.model.clone(), window, cx);
        self.forward_dialog = dialog.downgrade();
    }

    fn open_editor(&mut self, target: ObjectTarget, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.shell
            .update(cx, |shell, cx| shell.open_editor(key, target, cx));
    }

    fn filter_by_label(&mut self, selector: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, cx| browser.show_labels(selector, window, cx));
        }
    }

    fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.detail = None;
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, cx| browser.clear_open(cx));
        }
        cx.notify();
    }

    fn confirm(
        &mut self,
        operation: Operation,
        targets: Vec<ObjectTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = cx.weak_entity();
        let dialog = ObjectDialog::open(
            operation,
            self.key.clone(),
            targets,
            self.model.clone(),
            self.services.clone(),
            move |done, window, cx| {
                let _ = tab.update(cx, |tab, cx| match operation {
                    Operation::Delete => tab.objects_deleted(&done, cx),
                    Operation::Cordon | Operation::Uncordon | Operation::Drain => {
                        tab.reload_node(window, cx);
                    }
                    Operation::Restart | Operation::Run => {}
                });
            },
            window,
            cx,
        );
        self.object_dialog = dialog.downgrade();
    }

    /// The panel loads its object once, so it is opened again after the node
    /// changed.
    fn reload_node(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.detail.as_ref().map(|detail| detail.read(cx).target());
        if let Some(node) = open.filter(|open| is_node(&open.kind)).cloned() {
            self.open_object(node, window, cx);
        }
    }

    fn objects_deleted(&mut self, deleted: &[ObjectTarget], cx: &mut Context<Self>) {
        if let Some(browser) = &self.browser {
            browser.update(cx, |browser, cx| browser.uncheck(deleted, cx));
        }
        let open = self.detail.as_ref().map(|detail| detail.read(cx).target());
        if open.is_some_and(|open| deleted.contains(open)) {
            self.close_detail(cx);
        }
    }
}

impl gpui_kit::base::dock::Panel for ClusterTab {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn zoomable(&self, _: &App) -> bool {
        false
    }

    fn closable(&self, _: &App) -> bool {
        false
    }

    fn on_added_to(
        &mut self,
        _: WeakEntity<gpui_kit::base::dock::TabGroup>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let summary = self.summary(cx);
        let tab = cx.weak_entity();
        self.pinned = self
            .shell
            .update(cx, |shell, cx| shell.add_tab(summary, tab, cx));
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        self.shell.update(cx, |shell, cx| shell.remove_tab(id, cx));
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if active {
            self.activate(cx);
        }
    }
}

impl dock::Panel for ClusterTab {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let identity = self.model.read(cx).identity(&self.key);
        let contributions = self.services.contributions();
        let title = self.kind.as_ref().map(|kind| {
            (
                kind_icon(kind, &contributions),
                kind_title(kind, &contributions),
            )
        });
        div()
            .id(SharedString::from(format!("tab-title-{}", cx.entity_id())))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2()
            .when(!self.pinned, |this| this.italic())
            .child(div().size_2().rounded_full().bg(rgb(identity.color)))
            .when_some(title, |this, (icon, title)| {
                this.child(Icon::new(view_glyph(icon)).xsmall())
                    .child(title)
            })
            .child(identity.name)
            .when(identity.protected, |this| {
                this.child(t!("cluster.protected_tag").to_string())
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.activate(cx)),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.pin(cx);
                }
            }))
            .on_aux_click(close_on_middle_click(cx.entity_id(), self.shell.clone()))
            .child(close_button(cx.entity_id(), self.shell.clone()))
            .test_support()
    }
}

impl EventEmitter<PanelEvent> for ClusterTab {}

impl Focusable for ClusterTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ClusterTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let identity = model.identity(&self.key);
        let same_server = model.same_server(&self.key);
        let connect = can_connect(&model.connection(&self.key.context));

        div()
            .id("cluster-tab")
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.activate(cx)))
            .size_full()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .p_2()
            .child(div().h_1().w_full().flex_none().bg(rgb(identity.color)))
            .children(connection_notes(&self.key, &self.model, Notes::Actions, cx))
            .when(same_server && !connect, |this| {
                this.child(
                    div()
                        .flex()
                        .flex_1()
                        .w_full()
                        .gap_2()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .overflow_hidden()
                                .children(self.browser.clone()),
                        )
                        .children(self.detail.clone().map(|detail| {
                            div().w(px(DETAIL_WIDTH)).h_full().flex_none().child(detail)
                        })),
                )
            })
    }
}
