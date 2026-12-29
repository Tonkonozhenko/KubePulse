//! Asks before deleting, restarting, or running objects, or changing nodes. It names the cluster
//! and every object, and on a protected cluster it asks for a typed name. A
//! failed object stays in the list with its error, so confirming again retries
//! only what failed.

use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc};

use futures::{StreamExt as _, stream};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, WindowExt as _,
        button::Button,
        checkbox::Checkbox,
        dialog::Dialog,
        input::{Input, InputEvent, InputState},
        notification::Notification,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};
use kubepulse_cluster::{
    DrainError, DrainOptions, DrainStatus, DrainStream, ObjectError, ObjectTarget,
};
use rust_i18n::t;

use crate::{cluster_model::ClusterModel, identity::ClusterKey, services::ClusterServices};

/// Enough to finish quickly without flooding the API server.
const MAX_CONCURRENT_REQUESTS: usize = 8;
const MAX_LISTED_ROWS: usize = 8;
const ROW_HEIGHT: f32 = 24.;
const ROW_WITH_ERROR_HEIGHT: f32 = 40.;
/// A long error or list of blocked pods scrolls past this height.
const MAX_DETAIL_HEIGHT: f32 = 160.;

type OnDone = Rc<dyn Fn(Vec<ObjectTarget>, &mut Window, &mut App)>;

/// What the dialog does to its objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Delete,
    /// Rolls out new pods for a workload.
    Restart,
    /// Creates a Job from a CronJob.
    Run,
    /// Stops new pods from landing on a node.
    Cordon,
    Uncordon,
    /// Cordons a node and evicts its pods.
    Drain,
}

impl Operation {
    pub fn icon(self) -> IconName {
        match self {
            Self::Delete => IconName::Trash,
            Self::Restart => IconName::RotateCw,
            Self::Run => IconName::Play,
            Self::Cordon => IconName::Ban,
            Self::Uncordon => IconName::CircleCheck,
            Self::Drain => IconName::LogOut,
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Delete => t!("detail.delete"),
            Self::Restart => t!("restart.action"),
            Self::Run => t!("run.action"),
            Self::Cordon => t!("cordon.action"),
            Self::Uncordon => t!("uncordon.action"),
            Self::Drain => t!("drain.action"),
        }
        .to_string()
    }

    fn title(self, kind: &str, name: &str) -> String {
        match self {
            Self::Delete => t!("detail.delete_title", kind = kind, name = name),
            Self::Restart => t!("restart.title", kind = kind, name = name),
            Self::Run => t!("run.title", kind = kind, name = name),
            Self::Cordon => t!("cordon.title", kind = kind, name = name),
            Self::Uncordon => t!("uncordon.title", kind = kind, name = name),
            Self::Drain => t!("drain.title", kind = kind, name = name),
        }
        .to_string()
    }

    fn title_several(self, kind: &str, count: usize) -> String {
        match self {
            Self::Delete => t!("delete.title_several", kind = kind, count = count),
            Self::Restart => t!("restart.title_several", kind = kind, count = count),
            Self::Run => t!("run.title_several", kind = kind, count = count),
            Self::Cordon => t!("cordon.title_several", kind = kind, count = count),
            Self::Uncordon => t!("uncordon.title_several", kind = kind, count = count),
            Self::Drain => t!("drain.title_several", kind = kind, count = count),
        }
        .to_string()
    }

    fn progress(self, done: usize, total: usize) -> String {
        match self {
            Self::Delete => t!("delete.progress", done = done, total = total),
            Self::Restart => t!("restart.progress", done = done, total = total),
            Self::Run => t!("run.progress", done = done, total = total),
            Self::Cordon => t!("cordon.progress", done = done, total = total),
            Self::Uncordon => t!("uncordon.progress", done = done, total = total),
            Self::Drain => t!("drain.progress", done = done, total = total),
        }
        .to_string()
    }

    fn failed(self, error: &ObjectError) -> String {
        match self {
            Self::Delete => t!("detail.delete_failed", error = error),
            Self::Restart => t!("restart.failed", error = error),
            Self::Run => t!("run.failed", error = error),
            Self::Cordon => t!("cordon.failed", error = error),
            Self::Uncordon => t!("uncordon.failed", error = error),
            Self::Drain => t!("drain.failed", error = error),
        }
        .to_string()
    }

    /// Runs the operation on one object. A run answers with the created Job's
    /// name.
    async fn apply(
        self,
        services: Arc<dyn ClusterServices>,
        context: String,
        target: ObjectTarget,
    ) -> Result<Option<String>, ObjectError> {
        match self {
            Self::Delete => match services.delete_object(&context, target).await {
                Err(ObjectError::NotFound(_)) => Ok(None),
                result => result.map(|()| None),
            },
            Self::Restart => services
                .restart_object(&context, target)
                .await
                .map(|()| None),
            Self::Run => services.run_cronjob(&context, target).await.map(Some),
            Self::Cordon | Self::Uncordon => services
                .set_unschedulable(&context, target, self == Self::Cordon)
                .await
                .map(|()| None),
            Self::Drain => unreachable!("a drain runs in start_drain"),
        }
    }
}

/// Why a drain failed, one line for each reason.
fn drain_error(error: &DrainError) -> String {
    match error {
        DrainError::Object(error) => Operation::Drain.failed(error),
        DrainError::Evictions(failed) => failed
            .iter()
            .map(|(pod, error)| t!("drain.eviction_failed", pod = pod, error = error).to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        DrainError::Refused(refusal) => {
            let pods = |pods: &[String]| (!pods.is_empty()).then(|| pods.join(", "));
            let unmanaged = pods(&refusal.unmanaged)
                .map(|pods| t!("drain.refused_unmanaged", pods = pods).to_string());
            let local_data = pods(&refusal.local_data)
                .map(|pods| t!("drain.refused_local_data", pods = pods).to_string());
            let cordoned = refusal
                .cordoned
                .then(|| t!("drain.left_cordoned").to_string());
            [unmanaged, local_data, cordoned]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

/// The node being drained.
struct Draining {
    node: String,
    status: DrainStatus,
}

struct Item {
    target: ObjectTarget,
    error: Option<String>,
}

impl Item {
    fn label(&self) -> String {
        match &self.target.namespace {
            Some(namespace) => format!("{namespace}/{}", self.target.name),
            None => self.target.name.clone(),
        }
    }
}

pub struct ObjectDialog {
    operation: Operation,
    key: ClusterKey,
    model: Entity<ClusterModel>,
    services: Arc<dyn ClusterServices>,
    items: Vec<Item>,
    /// Fixed when opened, so that a retry of one object still asks for the same
    /// name.
    several: bool,
    running: bool,
    cancelled: bool,
    done: usize,
    total: usize,
    /// Jobs created by runs and not yet announced.
    created: Vec<String>,
    drain_options: DrainOptions,
    draining: Option<Draining>,
    /// Dropping it stops the drain.
    drain_task: Option<Task<()>>,
    typed_name: Entity<InputState>,
    name_matches: bool,
    on_done: OnDone,
    list: UniformListScrollHandle,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl ObjectDialog {
    /// Opens the dialog. `on_done` hears about every object the operation
    /// succeeded on, even if others failed or the user cancelled.
    #[expect(clippy::too_many_arguments, reason = "each is a separate input")]
    pub fn open(
        operation: Operation,
        key: ClusterKey,
        targets: Vec<ObjectTarget>,
        model: Entity<ClusterModel>,
        services: Arc<dyn ClusterServices>,
        on_done: impl Fn(Vec<ObjectTarget>, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let protected = model.read(cx).identity(&key).protected;
        let view = cx.new(|cx: &mut Context<Self>| {
            let several = targets.len() > 1;
            let placeholder = if several {
                t!("delete.type_cluster")
            } else {
                t!("detail.type_name")
            };
            let typed_name =
                cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.to_string()));
            let subscription = cx.subscribe(&typed_name, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.type_name(&text, cx);
                }
            });
            Self {
                operation,
                key,
                model,
                services,
                items: targets
                    .into_iter()
                    .map(|target| Item {
                        target,
                        error: None,
                    })
                    .collect(),
                several,
                running: false,
                cancelled: false,
                done: 0,
                total: 0,
                created: Vec::new(),
                drain_options: DrainOptions::default(),
                draining: None,
                drain_task: None,
                typed_name,
                name_matches: false,
                on_done: Rc::new(on_done),
                list: UniformListScrollHandle::new(),
                focus: cx.focus_handle(),
                _subscription: subscription,
            }
        });
        let initial_focus = Cell::new(true);
        let shown = view.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            // Without this the first button takes focus, and Enter would press it.
            if initial_focus.replace(false) {
                let view = shown.read(cx);
                let focus = if protected {
                    view.typed_name.focus_handle(cx)
                } else {
                    view.focus.clone()
                };
                focus.focus(window, cx);
            }
            shown.update(cx, |view, cx| view.dialog(dialog, cx))
        });
        view
    }

    pub fn type_name(&mut self, text: &str, cx: &mut Context<Self>) {
        self.name_matches = text == self.expected_name(cx);
        cx.notify();
    }

    fn expected_name(&self, cx: &App) -> String {
        match &*self.items {
            [item] if !self.several => item.target.name.clone(),
            _ => self.model.read(cx).identity(&self.key).name,
        }
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.running = true;
        self.done = 0;
        self.total = self.items.len();
        for item in &mut self.items {
            item.error = None;
        }
        cx.notify();

        if self.operation == Operation::Drain {
            self.start_drain(window, cx);
            return;
        }
        let operation = self.operation;
        let services = self.services.clone();
        let context = self.key.context.clone();
        let targets: Vec<_> = self.items.iter().map(|item| item.target.clone()).collect();
        let mut results = stream::iter(targets)
            .map(move |target| {
                let reply = operation.apply(services.clone(), context.clone(), target.clone());
                async move { (target, reply.await) }
            })
            .buffer_unordered(MAX_CONCURRENT_REQUESTS);
        // The dialog holds the only other handle, and closing it must not lose
        // what was already done.
        let alive = cx.entity();
        cx.spawn_in(window, async move |this, cx| {
            let mut succeeded = Vec::new();
            let mut failed = Vec::new();
            while let Some((target, result)) = results.next().await {
                let cancelled = this.update(cx, |this, cx| {
                    match result {
                        Ok(created) => {
                            this.created.extend(created);
                            succeeded.push(target);
                        }
                        Err(error) => failed.push(Item {
                            target,
                            error: Some(this.operation.failed(&error)),
                        }),
                    }
                    this.done += 1;
                    cx.notify();
                    this.cancelled
                });
                if cancelled.unwrap_or(true) {
                    break;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish(succeeded, failed, window, cx);
            });
            drop(alive);
        })
        .detach();
    }

    /// Drains one node after another.
    fn start_drain(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let services = self.services.clone();
        let context = self.key.context.clone();
        let options = self.drain_options;
        let targets: Vec<_> = self.items.iter().map(|item| item.target.clone()).collect();
        self.drain_task = Some(cx.spawn_in(window, async move |this, cx| {
            let mut succeeded = Vec::new();
            let mut failed = Vec::new();
            for target in targets {
                let stream = services.drain_node(&context, target.clone(), options);
                let mut updates = stream.as_ref().map(DrainStream::subscribe);
                let result = loop {
                    let Some(updates) = &mut updates else {
                        break Err(ObjectError::NotConnected.into());
                    };
                    let status = updates.borrow_and_update().clone();
                    let result = status.result.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.draining = Some(Draining {
                            node: target.name.clone(),
                            status,
                        });
                        cx.notify();
                    });
                    if let Some(result) = result {
                        break result;
                    }
                    if updates.changed().await.is_err() {
                        break Err(ObjectError::NotConnected.into());
                    }
                };
                match result {
                    Ok(()) => succeeded.push(target),
                    Err(error) => failed.push(Item {
                        target,
                        error: Some(drain_error(&error)),
                    }),
                }
                let _ = this.update(cx, |this, _| this.done += 1);
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.draining = None;
                this.finish(succeeded, failed, window, cx);
            });
        }));
    }

    fn finish(
        &mut self,
        succeeded: Vec<ObjectTarget>,
        failed: Vec<Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.running = false;
        let close = !self.cancelled && failed.is_empty();
        if !self.cancelled {
            self.items = failed;
        }
        cx.notify();
        if close {
            window.close_dialog(cx);
        }
        if close || self.cancelled {
            self.announce(window, cx);
        }
        // A drain that failed can still have cordoned its node.
        if !succeeded.is_empty() || self.operation == Operation::Drain {
            (self.on_done)(succeeded, window, cx);
        }
    }

    /// Names the Jobs created so far, once.
    fn announce(&mut self, window: &mut Window, cx: &mut App) {
        if self.created.is_empty() {
            return;
        }
        let names = std::mem::take(&mut self.created).join(", ");
        let message = t!("run.created", names = names).to_string();
        window.push_notification(Notification::success(message), cx);
    }

    /// Stops starting new requests. When nothing is running, the Jobs already
    /// created are announced now, because no finish will follow.
    fn cancel(&mut self, window: &mut Window, cx: &mut App) {
        self.cancelled = true;
        if self.running && self.drain_task.take().is_some() {
            self.running = false;
            (self.on_done)(Vec::new(), window, cx);
        }
        if !self.running {
            self.announce(window, cx);
        }
    }

    fn row_height(&self) -> Pixels {
        let has_errors = self.items.iter().any(|item| item.error.is_some());
        px(if has_errors {
            ROW_WITH_ERROR_HEIGHT
        } else {
            ROW_HEIGHT
        })
    }

    fn render_rows(&self, range: Range<usize>, cx: &App) -> Vec<AnyElement> {
        let danger = cx.theme().danger;
        let height = self.row_height();
        range
            .filter_map(|index| Some((index, self.items.get(index)?)))
            .map(|(index, item)| {
                let error = item.error.clone();
                div()
                    .id(("object-item", index))
                    .h(height)
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(div().truncate().child(item.label()))
                    .when_some(error, |this, error| {
                        let tooltip = SharedString::from(error.clone());
                        this.child(div().truncate().text_xs().text_color(danger).child(error))
                            .tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                    })
                    .test_support()
                    .into_any_element()
            })
            .collect()
    }

    fn render_list(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let height = self.row_height() * self.items.len().min(MAX_LISTED_ROWS) as f32;
        div().id("object-list").h(height).test_support().child(
            uniform_list(
                "object-items",
                self.items.len(),
                move |range, _, cx: &mut App| view.read(cx).render_rows(range, cx),
            )
            .size_full()
            .track_scroll(&self.list),
        )
    }

    fn render_drain_options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let options = self.drain_options;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(t!("drain.explanation").to_string())
            .child(
                Checkbox::new("drain-unmanaged")
                    .cursor_pointer()
                    .label(t!("drain.allow_unmanaged").to_string())
                    .checked(options.unmanaged)
                    .disabled(self.running)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.drain_options.unmanaged = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("drain-local-data")
                    .cursor_pointer()
                    .label(t!("drain.allow_local_data").to_string())
                    .checked(options.local_data)
                    .disabled(self.running)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.drain_options.local_data = *checked;
                        cx.notify();
                    })),
            )
    }

    fn render_draining(draining: &Draining, cx: &App) -> impl IntoElement + use<> {
        let status = &draining.status;
        let progress = t!(
            "drain.pods_gone",
            node = draining.node,
            gone = status.gone,
            total = status.total
        );
        let warning = cx.theme().warning;
        div()
            .id("drain-progress")
            .max_h(px(MAX_DETAIL_HEIGHT))
            .overflow_y_scroll()
            .text_xs()
            .child(progress.to_string())
            .children(status.blocked.iter().enumerate().map(|(index, blocked)| {
                let text = t!("drain.blocked", pod = blocked.pod, reason = blocked.reason);
                div()
                    .id(("drain-blocked", index))
                    .text_color(warning)
                    .child(text.to_string())
                    .test_support()
            }))
            .test_support()
    }

    fn title(&self) -> String {
        match &*self.items {
            [item] if !self.several => self
                .operation
                .title(&item.target.kind.kind, &item.target.name),
            items => self.operation.title_several(
                items.first().map_or("", |item| &item.target.kind.kind),
                items.len(),
            ),
        }
    }

    fn dialog(&self, dialog: Dialog, cx: &mut Context<Self>) -> Dialog {
        let identity = self.model.read(cx).identity(&self.key);
        let needs_name = identity.protected;
        let single = (!self.several).then(|| self.items.first()).flatten();
        let view = cx.weak_entity();
        let confirm = ((!needs_name || self.name_matches) && !self.running).then(|| {
            let view = view.clone();
            Button::new("object-confirm")
                .cursor_pointer()
                .icon(self.operation.icon())
                .label(self.operation.label())
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.start(window, cx));
                })
        });
        let cancel_view = view.clone();
        dialog
            .title(self.title())
            .overlay_closable(false)
            // Enter never confirms, so every operation takes a deliberate click.
            .on_ok(|_, _, _| false)
            .on_close(move |_, window, cx| {
                let _ = view.update(cx, |this, cx| this.cancel(window, cx));
            })
            .child(
                div()
                    .id("object-confirmation")
                    .track_focus(&self.focus)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(rgb(identity.color))
                            .child(t!("detail.cluster", name = identity.name).to_string()),
                    )
                    .when_some(single, |this, item| {
                        let namespace = item
                            .target
                            .namespace
                            .clone()
                            .unwrap_or_else(|| t!("detail.cluster_wide").to_string());
                        this.child(t!("detail.namespace_line", namespace = namespace).to_string())
                            .children(item.error.clone().map(|error| {
                                div()
                                    .id("object-error")
                                    .max_h(px(MAX_DETAIL_HEIGHT))
                                    .overflow_y_scroll()
                                    .child(error)
                                    .test_support()
                            }))
                    })
                    .when(self.several, |this| this.child(self.render_list(cx)))
                    .children(
                        (self.operation == Operation::Drain).then(|| self.render_drain_options(cx)),
                    )
                    .children(needs_name.then(|| t!("detail.protected").to_string()))
                    .children(needs_name.then(|| Input::new(&self.typed_name)))
                    .when(self.running, |this| {
                        this.child(
                            div()
                                .id("object-progress")
                                .text_xs()
                                .child(self.operation.progress(self.done, self.total))
                                .test_support(),
                        )
                    })
                    .children(
                        self.draining
                            .as_ref()
                            .map(|draining| Self::render_draining(draining, cx)),
                    )
                    .test_support(),
            )
            .footer(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("object-cancel")
                            .cursor_pointer()
                            .label(t!("common.cancel").to_string())
                            .on_click(move |_, window, cx| {
                                let _ = cancel_view.update(cx, |this, cx| this.cancel(window, cx));
                                window.close_dialog(cx);
                            }),
                    )
                    .children(confirm),
            )
    }
}
