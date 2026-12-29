//! One object: its metadata, status, events, and owners. Secret values stay
//! hidden until revealed, and deleting, restarting, or running always names the
//! target first.

use std::{borrow::Cow, collections::HashSet, sync::Arc};

use base64::Engine as _;
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        collapsible::Collapsible,
        description_list::DescriptionList,
        scroll::{Scrollbar, ScrollbarMode},
        tag::Tag,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};
use kubepulse_cluster::{EventRecord, ObjectTarget, ResourceKind};
use kubepulse_extension_api::{
    ClusterRef, DetailTabContribution, ExtensionRequest, ExtensionResponse, ObjectRef, UiNode,
};
use kubepulse_store::{
    Cell,
    pod::{Container, ContainerKind, containers},
};
use serde_json::Value;

use rust_i18n::t;

use crate::{
    cluster_model::ClusterModel,
    columns::{columns_for, is_pod, is_service, kind_operations, kind_ref},
    declarative::{DeclarativeView, FormSubmitted},
    health::{
        health_tone, is_cordoned, state_text, status_badge, status_cell_tone, termination_text,
    },
    identity::ClusterKey,
    object_dialog::Operation,
    services::ClusterServices,
    status::{Tone, condition_tone, event_tone, tone_tag},
};

pub enum DetailEvent {
    OpenOwner(ObjectTarget),
    Edit(ObjectTarget),
    Logs(ObjectTarget),
    Shell(ObjectTarget),
    Forward(ObjectTarget),
    /// Shows only the objects a label selector matches.
    FilterLabel(String),
    /// Asks before deleting, restarting, or running the object.
    Confirm(Operation, ObjectTarget),
    Close,
}

impl EventEmitter<DetailEvent> for DetailView {}

const HIDDEN_VALUE: &str = "••••••";

enum Load {
    Loading,
    Loaded(Value),
    Failed(String),
}

struct Owner {
    kind: String,
    name: String,
    target: Option<ObjectTarget>,
}

pub struct Condition {
    pub kind: String,
    pub status: String,
    pub reason: String,
    pub message: String,
    pub tone: Tone,
}

impl Condition {
    /// The tag's text, in the same `key=value` form as labels.
    pub fn label(&self) -> String {
        format!("{}={}", self.kind, self.status)
    }

    /// Its reason and message, if it has either.
    pub fn detail(&self) -> Option<String> {
        let detail = match (self.reason.is_empty(), self.message.is_empty()) {
            (true, true) => return None,
            (false, true) => self.reason.clone(),
            (true, false) => self.message.clone(),
            (false, false) => t!(
                "detail.condition_reason_message",
                reason = self.reason,
                message = self.message
            )
            .to_string(),
        };
        Some(t!("detail.condition_detail", kind = self.kind, detail = detail).to_string())
    }
}

fn conditions(object: &Value) -> Vec<Condition> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    object["status"]["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|condition| {
            let (kind, status) = (text(&condition["type"]), text(&condition["status"]));
            Condition {
                tone: condition_tone(&kind, &status),
                kind,
                status,
                reason: text(&condition["reason"]),
                message: text(&condition["message"]),
            }
        })
        .collect()
}

/// The same status the object's table shows. A kind with no status column
/// falls back to its phase, if it has one.
fn status_cell(
    target: &ObjectTarget,
    object: &Value,
    services: &dyn ClusterServices,
) -> Option<Cell> {
    let columns = columns_for(&target.kind, &services.contributions());
    let column = columns.declared.iter().find(|column| column.status);
    match column {
        Some(column) => Some(column.spec.evaluate(object)).filter(|cell| *cell != Cell::Empty),
        None => object["status"]["phase"]
            .as_str()
            .map(|phase| Cell::Text(phase.into())),
    }
}

fn decode(value: &str) -> String {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| t!("detail.binary_value").to_string())
}

fn owner_target(
    owner: &Value,
    namespace: Option<&str>,
    resources: &[ResourceKind],
) -> Option<ObjectTarget> {
    let api_version = owner["apiVersion"].as_str()?;
    let group = api_version.rsplit_once('/').map_or("", |(group, _)| group);
    let kind = owner["kind"].as_str()?;
    let served = resources
        .iter()
        .find(|served| served.kind == kind && served.group == group)?;
    Some(ObjectTarget {
        kind: served.clone(),
        namespace: served
            .namespaced
            .then(|| namespace.map(str::to_owned))
            .flatten(),
        name: owner["name"].as_str()?.to_owned(),
    })
}

pub struct DetailView {
    context: String,
    target: ObjectTarget,
    model: Entity<ClusterModel>,
    services: Arc<dyn ClusterServices>,
    object: Load,
    status: Option<Cell>,
    events: Vec<EventRecord>,
    events_error: Option<String>,
    revealed: HashSet<String>,
    annotations_open: bool,
    events_loaded: bool,
    body_scroll: ScrollHandle,
    tabs: Vec<(String, DetailTabContribution)>,
    extension_tab: Option<Entity<DeclarativeView>>,
    extension_error: Option<String>,
    extension_form: Option<Subscription>,
}

impl DetailView {
    pub fn new(
        key: ClusterKey,
        target: ObjectTarget,
        model: Entity<ClusterModel>,
        services: Arc<dyn ClusterServices>,
        cx: &mut Context<Self>,
    ) -> Self {
        let wanted = kind_ref(&target.kind);
        let tabs = services
            .contributions()
            .extensions
            .iter()
            .flat_map(|(extension, contributed)| {
                contributed
                    .detail_tabs
                    .iter()
                    .map(|tab| (extension.clone(), tab.clone()))
            })
            .filter(|(_, tab)| tab.kind == wanted)
            .collect();

        let context = key.context;
        let reply = services.get_object(&context, target.clone());
        let event_services = services.clone();
        let event_context = context.clone();
        let namespace = target.namespace.clone();
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let uid = result
                .as_ref()
                .ok()
                .and_then(|object| object["metadata"]["uid"].as_str())
                .map(str::to_owned);
            let _ = this.update(cx, |this, cx| {
                this.object = match result {
                    Ok(object) => {
                        this.status = status_cell(&this.target, &object, &*this.services);
                        Load::Loaded(object)
                    }
                    Err(error) => Load::Failed(t!("detail.load_failed", error = error).to_string()),
                };
                cx.notify();
            });
            if let Some(uid) = uid {
                let events = event_services.events(&event_context, namespace, uid).await;
                let _ = this.update(cx, |this, cx| {
                    this.events_loaded = true;
                    match events {
                        Ok(events) => this.events = events,
                        Err(error) => this.events_error = Some(error.to_string()),
                    }
                    cx.notify();
                });
            }
        })
        .detach();

        Self {
            context,
            target,
            model,
            services,
            object: Load::Loading,
            status: None,
            events: Vec::new(),
            events_error: None,
            revealed: HashSet::new(),
            annotations_open: false,
            events_loaded: false,
            body_scroll: ScrollHandle::new(),
            tabs,
            extension_tab: None,
            extension_error: None,
            extension_form: None,
        }
    }

    pub fn target(&self) -> &ObjectTarget {
        &self.target
    }

    pub fn object(&self) -> Option<&Value> {
        match &self.object {
            Load::Loaded(object) => Some(object),
            _ => None,
        }
    }

    pub fn events(&self) -> &[EventRecord] {
        &self.events
    }

    pub fn status(&self) -> Option<Cow<'_, str>> {
        self.status.as_ref().map(Cell::text)
    }

    /// The color of the status tag.
    pub fn status_tone(&self) -> Option<Tone> {
        self.status.as_ref().map(status_cell_tone)
    }

    pub fn conditions(&self) -> Vec<Condition> {
        self.object().map(conditions).unwrap_or_default()
    }

    /// Every container of a pod, whatever its kind. Empty for other kinds.
    pub fn containers(&self) -> Vec<Container> {
        self.object()
            .filter(|_| is_pod(&self.target.kind))
            .map(containers)
            .unwrap_or_default()
    }

    /// Each key with its value, as shown. A Secret's values stay out, because
    /// an annotation can hold a copy of its data.
    pub fn annotations(&self, object: &Value) -> Vec<(String, Option<String>)> {
        let shown = !self.is_secret();
        object["metadata"]["annotations"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| {
                let value = value.as_str().unwrap_or_default().to_owned();
                (key.clone(), shown.then_some(value))
            })
            .collect()
    }

    pub fn extension_tab(&self) -> Option<&Entity<DeclarativeView>> {
        self.extension_tab.as_ref()
    }

    pub fn extension_error(&self) -> Option<&str> {
        self.extension_error.as_deref()
    }

    /// What the view shows for a Secret key: its mask until revealed.
    pub fn secret_text(&self, key: &str) -> Option<String> {
        let value = self.object()?["data"].get(key)?;
        Some(if self.revealed.contains(key) {
            decode(value.as_str().unwrap_or_default())
        } else {
            HIDDEN_VALUE.to_owned()
        })
    }

    fn is_secret(&self) -> bool {
        self.target.kind.kind == "Secret" && self.target.kind.group.is_empty()
    }

    fn open_tab(
        &mut self,
        extension: String,
        tab: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = ObjectRef {
            cluster: ClusterRef(self.context.clone()),
            kind: kind_ref(&self.target.kind),
            namespace: self.target.namespace.clone(),
            name: self.target.name.clone(),
        };
        let request = ExtensionRequest::RenderDetailTab { tab, target };
        let reply = self.services.extension(&extension, request);
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(ExtensionResponse::Ui { root }) => {
                        this.show_extension_ui(extension, root, window, cx);
                    }
                    Ok(_) => this.extension_error = Some(t!("detail.extension_no_ui").to_string()),
                    Err(error) => {
                        this.extension_error =
                            Some(t!("detail.extension_failed", error = error).to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_extension_ui(
        &mut self,
        extension: String,
        root: UiNode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| DeclarativeView::new(root, window, cx));
        self.extension_form = Some(cx.subscribe_in(
            &view,
            window,
            move |this, _, submitted: &FormSubmitted, window, cx| {
                this.submit_form(extension.clone(), submitted, window, cx);
            },
        ));
        self.extension_error = None;
        self.extension_tab = Some(view);
    }

    /// Sends a form to its extension. If it answers with an interface, that
    /// replaces the form.
    fn submit_form(
        &mut self,
        extension: String,
        submitted: &FormSubmitted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = ExtensionRequest::SubmitForm {
            form: submitted.form.clone(),
            values: submitted.values.clone(),
        };
        let reply = self.services.extension(&extension, request);
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(ExtensionResponse::Ui { root }) => {
                        this.show_extension_ui(extension, root, window, cx);
                    }
                    Ok(_) => this.extension_error = None,
                    Err(error) => {
                        this.extension_error =
                            Some(t!("detail.extension_failed", error = error).to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn owners(&self, object: &Value, cx: &App) -> Vec<Owner> {
        let resources = self
            .model
            .read(cx)
            .status(&self.context)
            .map(|status| status.resources.clone())
            .unwrap_or_default();
        let namespace = self.target.namespace.as_deref();
        object["metadata"]["ownerReferences"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|owner| Owner {
                kind: owner["kind"].as_str().unwrap_or_default().to_owned(),
                name: owner["name"].as_str().unwrap_or_default().to_owned(),
                target: owner_target(owner, namespace, &resources),
            })
            .collect()
    }

    fn render_secret(&self, object: &Value, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows: Vec<_> = object["data"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, _)| {
                let shown = self.revealed.contains(key);
                let text = self.secret_text(key).unwrap_or_default();
                let toggle = key.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(key.clone())
                    .child(
                        div()
                            .id(SharedString::from(format!("secret-value-{key}")))
                            .child(text)
                            .test_support(),
                    )
                    .child(
                        Button::new(format!("reveal-{key}"))
                            .cursor_pointer()
                            .icon(if shown {
                                IconName::EyeOff
                            } else {
                                IconName::Eye
                            })
                            .label(
                                if shown {
                                    t!("detail.hide")
                                } else {
                                    t!("detail.reveal")
                                }
                                .to_string(),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.revealed.remove(&toggle) {
                                    this.revealed.insert(toggle.clone());
                                }
                                cx.notify();
                            })),
                    )
            })
            .collect();
        div()
            .id("secret-values")
            .flex()
            .flex_col()
            .gap_1()
            .children(rows)
            .test_support()
    }
}

impl DetailView {
    fn render_header(&self, loaded: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let close = Button::new("close-detail")
            .cursor_pointer()
            .icon(IconName::X)
            .ghost()
            .xsmall()
            .tab_stop(false)
            .tooltip(t!("detail.close").to_string())
            .on_click(cx.listener(|_, _, _, cx| cx.emit(DetailEvent::Close)));
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} {}", self.target.kind.kind, self.target.name)),
            )
            .children(
                self.status
                    .as_ref()
                    .map(|status| status_badge("detail-issues", status)),
            )
            .child(close);
        let logs = (loaded && is_pod(&self.target.kind)).then(|| {
            Button::new("view-logs")
                .cursor_pointer()
                .icon(IconName::Logs)
                .small()
                .label(t!("detail.logs").to_string())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.emit(DetailEvent::Logs(this.target.clone()));
                }))
        });
        let shell = (loaded && is_pod(&self.target.kind)).then(|| {
            Button::new("open-shell")
                .cursor_pointer()
                .icon(IconName::SquareTerminal)
                .small()
                .label(t!("detail.shell").to_string())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.emit(DetailEvent::Shell(this.target.clone()));
                }))
        });
        let forwardable = is_pod(&self.target.kind) || is_service(&self.target.kind);
        let forward = (loaded && forwardable).then(|| {
            Button::new("open-forward")
                .cursor_pointer()
                .icon(IconName::ArrowRightLeft)
                .small()
                .label(t!("forward.action").to_string())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.emit(DetailEvent::Forward(this.target.clone()));
                }))
        });
        let cordoned = self.status.as_ref().is_some_and(is_cordoned);
        let operations: Vec<_> = kind_operations(&self.target.kind)
            .iter()
            .filter(|operation| match operation {
                Operation::Cordon => !cordoned,
                Operation::Uncordon => cordoned,
                _ => true,
            })
            .filter(|_| loaded)
            .map(|&operation| {
                let id = match operation {
                    Operation::Run => "run-object",
                    Operation::Cordon => "cordon-object",
                    Operation::Uncordon => "uncordon-object",
                    Operation::Drain => "drain-object",
                    _ => "restart-object",
                };
                Button::new(id)
                    .cursor_pointer()
                    .icon(operation.icon())
                    .small()
                    .label(operation.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.emit(DetailEvent::Confirm(operation, this.target.clone()));
                    }))
            })
            .collect();
        let actions = loaded.then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(logs)
                .children(shell)
                .children(forward)
                .children(operations)
                .child(
                    Button::new("edit-object")
                        .cursor_pointer()
                        .icon(IconName::Pencil)
                        .small()
                        .label(t!("detail.edit").to_string())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.emit(DetailEvent::Edit(this.target.clone()));
                        })),
                )
                .child(
                    Button::new("delete-object")
                        .cursor_pointer()
                        .icon(IconName::Trash)
                        .small()
                        .label(t!("detail.delete").to_string())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.emit(DetailEvent::Confirm(Operation::Delete, this.target.clone()));
                        })),
                )
        });
        div()
            .id("detail-header")
            .flex()
            .flex_none()
            .flex_col()
            .gap_2()
            .child(title)
            .children(actions)
            .test_support()
    }

    fn render_containers(&self, muted: Hsla) -> Option<impl IntoElement + use<>> {
        let containers = self.containers();
        if containers.is_empty() {
            return None;
        }
        let rows = containers
            .iter()
            .enumerate()
            .map(|(index, container)| render_container(index, container, muted));
        Some(
            section(
                "detail-containers",
                t!("detail.containers").to_string(),
                muted,
            )
            .children(rows)
            .test_support(),
        )
    }

    fn render_labels(
        &self,
        object: &Value,
        muted: Hsla,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let labels = object["metadata"]["labels"]
            .as_object()
            .filter(|labels| !labels.is_empty())?;
        let tags: Vec<_> = labels
            .iter()
            .map(|(key, value)| {
                let label = format!("{key}={}", value.as_str().unwrap_or_default());
                div()
                    .flex()
                    .items_center()
                    .max_w_full()
                    .child(Tag::secondary().small().min_w_0().child(label.clone()))
                    .child(
                        Button::new(format!("filter-label-{key}"))
                            .cursor_pointer()
                            .icon(IconName::Funnel)
                            .ghost()
                            .xsmall()
                            .flex_none()
                            .tooltip(t!("detail.filter_label").to_string())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(DetailEvent::FilterLabel(label.clone()));
                            })),
                    )
            })
            .collect();
        Some(
            section("detail-labels", t!("detail.labels").to_string(), muted)
                .child(div().flex().flex_wrap().gap_1().children(tags))
                .test_support(),
        )
    }

    fn render_conditions(&self, object: &Value, muted: Hsla) -> Option<impl IntoElement + use<>> {
        let conditions = conditions(object);
        if conditions.is_empty() {
            return None;
        }
        let tags = conditions.iter().enumerate().map(|(index, condition)| {
            let tooltip = condition.detail();
            div()
                .id(("condition", index))
                .child(tone_tag(condition.tone).child(condition.label()))
                .when_some(tooltip, |this, tooltip| {
                    let tooltip = SharedString::from(tooltip);
                    this.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                })
                .test_support()
        });
        let details = conditions
            .iter()
            .enumerate()
            .filter_map(|(index, condition)| {
                let detail = condition.detail()?;
                Some(
                    div()
                        .id(("condition-detail", index))
                        .text_xs()
                        .text_color(muted)
                        .child(detail)
                        .test_support(),
                )
            });
        Some(
            section(
                "detail-conditions",
                t!("detail.conditions").to_string(),
                muted,
            )
            .child(div().flex().flex_wrap().gap_1().children(tags))
            .children(details)
            .test_support(),
        )
    }

    fn render_annotations(
        &self,
        object: &Value,
        muted: Hsla,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let annotations = self.annotations(object);
        if annotations.is_empty() {
            return None;
        }
        let open = self.annotations_open;
        let rows = annotations
            .into_iter()
            .filter(|_| open)
            .map(move |(key, value)| {
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_xs().text_color(muted).child(key))
                    .children(value)
            });
        Some(
            Collapsible::new()
                .open(open)
                .child(
                    Button::new("toggle-annotations")
                        .cursor_pointer()
                        .icon(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .ghost()
                        .xsmall()
                        .label(t!("detail.annotations").to_string())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.annotations_open = !this.annotations_open;
                            cx.notify();
                        })),
                )
                .content(
                    div()
                        .id("detail-annotations")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(rows)
                        .test_support(),
                ),
        )
    }

    fn render_events(&self, muted: Hsla) -> impl IntoElement + use<> {
        let events: Vec<_> = self
            .events
            .iter()
            .enumerate()
            .map(|(index, event)| {
                let count = t!("detail.event_count", count = event.count).to_string();
                div()
                    .id(("detail-event", index))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(tone_tag(event_tone(&event.kind)).child(event.kind.clone()))
                            .child(event.reason.clone())
                            .child(div().text_xs().text_color(muted).child(count)),
                    )
                    .child(event.message.clone())
                    .test_support()
            })
            .collect();
        let none = self.events_loaded && self.events.is_empty() && self.events_error.is_none();
        section("detail-events", t!("detail.events").to_string(), muted)
            .children(events)
            .children(none.then(|| {
                div()
                    .id("no-events")
                    .child(t!("detail.no_events").to_string())
                    .test_support()
            }))
            .children(self.events_error.clone().map(|error| {
                div()
                    .id("events-error")
                    .child(t!("detail.events_failed", error = error).to_string())
                    .test_support()
            }))
            .test_support()
    }
}

fn render_container(index: usize, container: &Container, muted: Hsla) -> impl IntoElement + use<> {
    let kind = match container.kind {
        ContainerKind::Regular => None,
        ContainerKind::Sidecar => Some(t!("container.sidecar")),
        ContainerKind::Init => Some(t!("container.init")),
        ContainerKind::Ephemeral => Some(t!("container.ephemeral")),
    };
    let ready = if container.ready {
        t!("container.ready")
    } else {
        t!("container.not_ready")
    };
    let restarts = t!("container.restarts", count = container.restarts);
    let state = tone_tag(health_tone(container.health))
        .child(state_text(container.state, container.health));
    div()
        .id(("detail-container", index))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(container.name.to_string())
                .children(kind.map(|kind| Tag::secondary().small().child(kind.to_string())))
                .child(state)
                .children(container.reason.as_deref().map(str::to_owned))
                .child(div().text_xs().text_color(muted).child(ready.to_string()))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(restarts.to_string()),
                ),
        )
        .children(container.last.as_ref().map(|last| {
            div()
                .text_xs()
                .text_color(muted)
                .child(termination_text(last))
        }))
        .test_support()
}

/// A titled block of the panel.
fn section(id: &'static str, title: String, muted: Hsla) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(muted).child(title))
}

impl Render for DetailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let loaded = matches!(self.object, Load::Loaded(_));
        let root = div()
            .id("detail-view")
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.render_header(loaded, cx));

        let object = match &self.object {
            Load::Loading => return root.child(t!("common.loading").to_string()).test_support(),
            Load::Failed(message) => {
                return root
                    .child(
                        div()
                            .id("detail-error")
                            .child(message.clone())
                            .test_support(),
                    )
                    .test_support();
            }
            Load::Loaded(object) => object.clone(),
        };

        let metadata = &object["metadata"];
        let text = |value: &Value| value.as_str().unwrap_or("-").to_owned();
        let list = DescriptionList::new()
            .columns(1)
            .item(
                t!("column.namespace").to_string(),
                text(&metadata["namespace"]),
                1,
            )
            .item(
                t!("column.created").to_string(),
                text(&metadata["creationTimestamp"]),
                1,
            )
            .item(t!("detail.uid").to_string(), text(&metadata["uid"]), 1);

        let owners = self.owners(&object, cx);
        let owner_rows: Vec<AnyElement> = owners
            .into_iter()
            .map(|owner| match owner.target {
                Some(target) => Button::new(format!("owner-{}", owner.name))
                    .cursor_pointer()
                    .label(format!("{} {}", owner.kind, owner.name))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(DetailEvent::OpenOwner(target.clone()));
                    }))
                    .into_any_element(),
                None => div()
                    .child(format!("{} {}", owner.kind, owner.name))
                    .into_any_element(),
            })
            .collect();

        let tab_buttons: Vec<_> = self
            .tabs
            .iter()
            .map(|(extension, tab)| {
                let (extension, id) = (extension.clone(), tab.id.clone());
                Button::new(format!("detail-tab-{}", tab.id))
                    .cursor_pointer()
                    .label(tab.title.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_tab(extension.clone(), id.clone(), window, cx);
                    }))
            })
            .collect();

        let secret = self.is_secret().then(|| self.render_secret(&object, cx));

        // The sections sit in their own column, so that too little room scrolls
        // the body rather than shrinking them.
        let sections = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().id("detail-summary").child(list).test_support())
            .children(self.render_containers(muted))
            .children(self.render_labels(&object, muted, cx))
            .children(self.render_conditions(&object, muted))
            .children(self.render_annotations(&object, muted, cx))
            .children((!owner_rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1()
                    .child(
                        div()
                            .text_color(muted)
                            .child(t!("detail.owners").to_string()),
                    )
                    .children(owner_rows)
            }))
            .children(secret)
            .child(self.render_events(muted))
            .child(div().flex().gap_1().children(tab_buttons))
            .children(self.extension_tab.clone())
            .children(
                self.extension_error
                    .clone()
                    .map(|error| div().id("detail-tab-error").child(error).test_support()),
            );

        root.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("detail-body")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.body_scroll)
                        .child(sections)
                        .test_support(),
                )
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .h_full()
                        .w(Scrollbar::width())
                        .child(
                            Scrollbar::vertical(&self.body_scroll)
                                .viewport_from_layout()
                                .mode(ScrollbarMode::Always),
                        ),
                ),
        )
        .test_support()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Tone, conditions};

    #[test]
    fn conditions_keep_their_text_and_read_their_health() {
        let object = json!({"status": {"conditions": [
            {"type": "Ready", "status": "False", "reason": "Crash", "message": "no"},
            {"type": "DiskPressure", "status": "False"},
        ]}});
        let conditions = conditions(&object);
        assert_eq!(conditions[0].kind, "Ready");
        assert_eq!(conditions[0].status, "False");
        assert_eq!(conditions[0].reason, "Crash");
        assert_eq!(conditions[0].message, "no");
        assert_eq!(conditions[0].tone, Tone::Warning);
        assert_eq!(conditions[1].tone, Tone::Success);
        assert_eq!(conditions[1].reason, "");
    }
}
