//! The table for one kind. Each browser has its own view of the shared store,
//! so two tabs keep their own filter, sort, and scroll position. The namespace
//! selection belongs to the cluster, so every namespaced table shares it.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Range,
    sync::Arc,
    time::Duration,
};

use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme as _, Colorize as _, Icon, IndexPath, Sizable as _, Size,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        combobox::{Combobox, ComboboxEvent, ComboboxState},
        input::{Input, InputEvent, InputState},
        menu::{PopupMenu, PopupMenuItem},
        scroll::{Scrollbar, ScrollbarMode},
        searchable_list::SearchableVec,
        table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState},
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
    *,
};
use kubepulse_cluster::{ObjectTarget, ResourceKind};
use kubepulse_extension_api::{ClusterRef, ExtensionRequest, ExtensionResponse, ObjectRef};
use kubepulse_store::{
    Cell, Containers, LabelSelector, Restarts, Row, Snapshot, SortDirection, SortKey, View,
    ViewQuery,
};

use chrono::{DateTime, Utc};
use rust_i18n::t;
use tokio::sync::watch;

use crate::{
    age::{age, freshness},
    cluster_model::{ClusterModel, ClusterModelEvent},
    columns::{
        ComputedColumn, KindColumns, is_cronjob, is_node, is_pod, is_restartable, is_service,
        kind_operations, kind_ref,
    },
    health::{
        SQUARE, SQUARE_GAP, containers_text, explained, hidden_text, is_cordoned,
        last_restart_text, recent_restarts_text, squares, status_badge, status_cell_tone,
    },
    identity::ClusterKey,
    object_dialog::Operation,
    services::ClusterServices,
    status::{TAG_BORDER, TAG_PADDING_REMS, TAG_TEXT_REMS, Tone, tone_color},
};

const PENDING_CELL: &str = "…";

const SELECT_COLUMN: usize = 0;
const NAME_COLUMN: usize = 1;
const SELECT_WIDTH: f32 = 40.;
/// The xsmall icon buttons in rows, and the gap beside them.
const ACTION_BUTTON_REMS: f32 = 1.25;
const ACTION_GAP_REMS: f32 = 0.25;

/// The table's default size draws text at `text_sm`, 8 px from each side.
const CELL_TEXT_REMS: f32 = 0.875;
const CELL_PADDING: f32 = 8.;
/// The table's sort icon in a sortable header, with 2 px on each side.
const SORT_ICON_REMS: f32 = 0.75;
const SORT_ICON_PADDING: f32 = 4.;
/// How many of a column's longest values, by characters, a fit measures.
const FIT_CANDIDATES: usize = 8;
/// How often ages are redrawn, so the youngest stay correct to the second.
const AGE_REFRESH: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnRole {
    /// The checkbox and actions columns, which never change width.
    Control,
    Name,
    Namespace,
    Status,
    Containers,
    Timestamp,
    Text,
}

/// A column's starting width, the narrowest it gets, and the widest an
/// automatic fit makes it.
#[derive(Clone, Copy, Debug)]
struct Widths {
    initial: f32,
    min: f32,
    cap: f32,
}

impl ColumnRole {
    fn widths(self) -> Option<Widths> {
        let (initial, min, cap) = match self {
            Self::Control => return None,
            Self::Name => (240., 120., 480.),
            Self::Namespace => (140., 80., 280.),
            Self::Status => (130., 80., 240.),
            Self::Containers => (110., 60., 240.),
            Self::Timestamp => (90., 60., 160.),
            Self::Text => (110., 60., 320.),
        };
        Some(Widths { initial, min, cap })
    }
}

/// The role of each table column, in table order.
pub fn column_roles(namespaced: bool, columns: &KindColumns) -> Vec<ColumnRole> {
    let mut roles = vec![ColumnRole::Control, ColumnRole::Name];
    if namespaced {
        roles.push(ColumnRole::Namespace);
    }
    roles.extend(columns.declared.iter().map(|column| {
        if column.status {
            ColumnRole::Status
        } else if column.containers {
            ColumnRole::Containers
        } else if column.timestamp {
            ColumnRole::Timestamp
        } else {
            ColumnRole::Text
        }
    }));
    roles.extend(columns.computed.iter().map(|_| ColumnRole::Text));
    roles.push(ColumnRole::Control);
    roles
}

/// The table's columns at their initial widths, and their roles.
fn table_columns(
    kind: &ResourceKind,
    columns: &KindColumns,
    window: &Window,
    cx: &App,
) -> (Vec<Column>, Vec<ColumnRole>) {
    let actions_width = actions_width(row_actions(kind).len(), window.rem_size());
    let mut table_columns = vec![
        control_column("select", SELECT_WIDTH).fixed_left(),
        Column::new("name", t!("column.name").to_string()).sortable(),
    ];
    if kind.namespaced {
        table_columns.push(Column::new("namespace", t!("column.namespace").to_string()).sortable());
    }
    for column in &columns.declared {
        table_columns
            .push(Column::new(column.spec.id.to_string(), column.title.to_string()).sortable());
    }
    for column in &columns.computed {
        table_columns.push(Column::new(column.id.clone(), column.title.clone()));
    }
    table_columns.push(control_column("actions", actions_width).fixed_right().p_0());
    let roles = column_roles(kind.namespaced, columns);
    let table_columns = table_columns
        .into_iter()
        .zip(&roles)
        .map(|(column, role)| match role.widths() {
            None => column,
            Some(widths) => {
                let header = header_width(&column, window, cx) + px(2. * CELL_PADDING);
                column
                    .min_width(px(widths.min))
                    .width(px(widths.initial).max(header.ceil()))
            }
        })
        .collect();
    (table_columns, roles)
}

/// How wide `text` is drawn in the theme's font at `size` rems.
pub fn text_width(text: &str, size: f32, window: &Window, cx: &App) -> Pixels {
    let run = TextRun {
        len: text.len(),
        font: font(cx.theme().font_family.clone()),
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(
            SharedString::from(text.to_owned()),
            window.rem_size() * size,
            &[run],
            None,
        )
        .width
}

/// A header's name, and the sort icon of a sortable column.
pub fn header_width(column: &Column, window: &Window, cx: &App) -> Pixels {
    let name = text_width(&column.name, CELL_TEXT_REMS, window, cx);
    if column.sort.is_some() {
        name + window.rem_size() * SORT_ICON_REMS + px(SORT_ICON_PADDING)
    } else {
        name
    }
}

/// A cell's content, drawn as plain text or as a status tag.
pub fn value_width(text: &str, status: bool, window: &Window, cx: &App) -> Pixels {
    if status {
        text_width(text, TAG_TEXT_REMS, window, cx)
            + window.rem_size() * (2. * TAG_PADDING_REMS)
            + px(2. * TAG_BORDER)
    } else {
        text_width(text, CELL_TEXT_REMS, window, cx)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Logs,
    Shell,
    Forward,
    Restart,
    Cordon,
    Uncordon,
    Drain,
    Run,
    Edit,
    Delete,
}

impl RowAction {
    /// A cordoned node offers Uncordon in the place of Cordon.
    fn for_row(self, row: &Row) -> Self {
        match self {
            Self::Cordon if row.cells.iter().any(is_cordoned) => Self::Uncordon,
            action => action,
        }
    }

    fn button_id(self) -> &'static str {
        match self {
            Self::Logs => "row-logs",
            Self::Shell => "row-shell",
            Self::Forward => "row-forward",
            Self::Restart => "row-restart",
            Self::Cordon => "row-cordon",
            Self::Uncordon => "row-uncordon",
            Self::Drain => "row-drain",
            Self::Run => "row-run",
            Self::Edit => "row-edit",
            Self::Delete => "row-delete",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Logs => IconName::Logs,
            Self::Shell => IconName::SquareTerminal,
            Self::Forward => IconName::ArrowRightLeft,
            Self::Restart => Operation::Restart.icon(),
            Self::Cordon => Operation::Cordon.icon(),
            Self::Uncordon => Operation::Uncordon.icon(),
            Self::Drain => Operation::Drain.icon(),
            Self::Run => Operation::Run.icon(),
            Self::Edit => IconName::Pencil,
            Self::Delete => IconName::Trash,
        }
    }

    fn label(self) -> String {
        match self {
            Self::Logs => t!("detail.logs").to_string(),
            Self::Shell => t!("detail.shell").to_string(),
            Self::Forward => t!("forward.action").to_string(),
            Self::Restart => Operation::Restart.label(),
            Self::Cordon => Operation::Cordon.label(),
            Self::Uncordon => Operation::Uncordon.label(),
            Self::Drain => Operation::Drain.label(),
            Self::Run => Operation::Run.label(),
            Self::Edit => t!("detail.edit").to_string(),
            Self::Delete => Operation::Delete.label(),
        }
    }
}

fn row_actions(kind: &ResourceKind) -> &'static [RowAction] {
    if is_pod(kind) {
        &[
            RowAction::Logs,
            RowAction::Shell,
            RowAction::Forward,
            RowAction::Edit,
            RowAction::Delete,
        ]
    } else if is_service(kind) {
        &[RowAction::Forward, RowAction::Edit, RowAction::Delete]
    } else if is_restartable(kind) {
        &[RowAction::Restart, RowAction::Edit, RowAction::Delete]
    } else if is_node(kind) {
        &[
            RowAction::Cordon,
            RowAction::Drain,
            RowAction::Edit,
            RowAction::Delete,
        ]
    } else if is_cronjob(kind) {
        &[RowAction::Run, RowAction::Edit, RowAction::Delete]
    } else {
        &[RowAction::Edit, RowAction::Delete]
    }
}

/// A fixed column that takes no part in sorting, moving, or selection.
fn control_column(key: &'static str, width: f32) -> Column {
    Column::new(key, "")
        .width(px(width))
        .movable(false)
        .resizable(false)
        .selectable(false)
}

/// Exactly the buttons of `actions` actions, each with a gap before it.
fn actions_width(actions: usize, rem: Pixels) -> f32 {
    let buttons = actions as f32 * ACTION_BUTTON_REMS;
    let gaps = actions as f32 * ACTION_GAP_REMS;
    f32::from(rem) * (buttons + gaps)
}

fn display_only_checkbox(id: impl Into<ElementId>, checked: bool) -> Checkbox {
    Checkbox::new(id)
        .cursor_pointer()
        .checked(checked)
        .tab_stop(false)
        .cursor_pointer()
}

/// A containers cell as drawn: the squares, the gaps, and the hidden count.
pub fn containers_width(containers: &Containers, window: &Window, cx: &App) -> Pixels {
    let (shown, hidden) = squares(containers);
    let squares = shown.len() as f32 * (SQUARE + SQUARE_GAP) - SQUARE_GAP;
    let hidden = hidden.map_or(px(0.), |(hidden, _)| {
        px(SQUARE_GAP) + text_width(&hidden_text(hidden), CELL_TEXT_REMS, window, cx)
    });
    px(squares) + hidden
}

fn render_containers(
    row_ix: usize,
    col_ix: usize,
    containers: &Containers,
    cx: &App,
) -> AnyElement {
    let (shown, hidden) = squares(containers);
    let squares = shown.into_iter().enumerate().map(|(index, tone)| {
        div()
            .id(SharedString::from(format!("container-{row_ix}:{index}")))
            .flex_none()
            .size(px(SQUARE))
            .rounded(px(SQUARE_GAP))
            .bg(tone_color(tone, cx))
            .test_support()
    });
    let hidden = hidden.map(|(count, tone)| {
        div()
            .id(SharedString::from(format!("containers-hidden-{row_ix}")))
            .flex_none()
            .text_color(tone_color(tone, cx))
            .child(hidden_text(count))
            .test_support()
    });
    let id = SharedString::from(format!("containers-{row_ix}:{col_ix}"));
    explained(id, containers_text(containers))
        .flex()
        .items_center()
        .gap(px(SQUARE_GAP))
        .children(squares)
        .children(hidden)
        .test_support()
        .into_any_element()
}

fn render_restarts(row_ix: usize, col_ix: usize, restarts: &Restarts, cx: &App) -> AnyElement {
    let text = match recent_restarts_text(restarts, Utc::now()) {
        Some(recent) => div()
            .text_color(tone_color(Tone::Warning, cx))
            .child(recent),
        None => div().child(restarts.total.to_string()),
    }
    .w_full()
    .overflow_hidden()
    .text_ellipsis();
    let id = SharedString::from(format!("restarts-{row_ix}:{col_ix}"));
    match last_restart_text(restarts) {
        Some(last) => explained(id, last)
            .w_full()
            .child(text)
            .test_support()
            .into_any_element(),
        None => text.into_any_element(),
    }
}

/// An amount in a readable unit, with the exact value on hover.
fn render_quantity(row_ix: usize, col_ix: usize, exact: &str, readable: String) -> AnyElement {
    let id = SharedString::from(format!("quantity-{row_ix}:{col_ix}"));
    explained(id, exact.to_owned())
        .w_full()
        .overflow_hidden()
        .text_ellipsis()
        .child(readable)
        .test_support()
        .into_any_element()
}

type NamespacePicker = ComboboxState<SearchableVec<String>>;

/// A computed value and the row it was computed for. A change replaces the row,
/// which is how an out-of-date value is noticed.
struct ComputedCell {
    row: Arc<Row>,
    text: String,
}

pub struct RowsDelegate {
    rows: Vec<Arc<Row>>,
    table_columns: Vec<Column>,
    columns: KindColumns,
    namespaced: bool,
    browser: WeakEntity<ResourceBrowser>,
    computed: HashMap<(usize, Arc<str>), ComputedCell>,
    visible: Range<usize>,
    actions: &'static [RowAction],
    /// Only ever holds rows in `rows`, so nothing hidden can be deleted.
    checked: HashSet<Arc<str>>,
    /// The row a Shift+click extends from.
    anchor: Option<Arc<str>>,
    roles: Vec<ColumnRole>,
    /// Set while the browser fits columns itself, which stops at each
    /// column's cap. A fit the user asks for goes past it.
    auto_fit: bool,
}

impl RowsDelegate {
    /// The columns before the declared ones: the checkbox, the name, and for
    /// namespaced kinds the namespace.
    fn leading_columns(&self) -> usize {
        if self.namespaced { 3 } else { 2 }
    }

    /// The last column, pinned to the right edge.
    fn actions_column(&self) -> usize {
        self.table_columns.len() - 1
    }

    fn sort_key(&self, col_ix: usize) -> Option<SortKey> {
        let lead = self.leading_columns();
        match col_ix {
            SELECT_COLUMN => None,
            NAME_COLUMN => Some(SortKey::Name),
            index if index < lead => Some(SortKey::Namespace),
            index if index - lead < self.columns.declared.len() => {
                Some(SortKey::Column(index - lead))
            }
            _ => None,
        }
    }

    fn is_status_column(&self, col_ix: usize) -> bool {
        col_ix
            .checked_sub(self.leading_columns())
            .and_then(|index| self.columns.declared.get(index))
            .is_some_and(|column| column.status)
    }

    fn is_timestamp_column(&self, col_ix: usize) -> bool {
        self.roles.get(col_ix) == Some(&ColumnRole::Timestamp)
    }

    /// Every kind has the Created column, after its other declared ones.
    fn is_created_column(&self, col_ix: usize) -> bool {
        col_ix + 1 == self.leading_columns() + self.columns.declared.len()
    }

    /// The color of a Created cell, which fades to the plain text color as the
    /// object ages, or `None` for any other cell.
    pub fn created_color(
        &self,
        row_ix: usize,
        col_ix: usize,
        now: DateTime<Utc>,
        cx: &App,
    ) -> Option<Hsla> {
        if !self.is_created_column(col_ix) {
            return None;
        }
        let fresh = freshness(&self.cell_text(row_ix, col_ix, cx), now)?;
        let theme = cx.theme();
        Some(theme.info.mix_oklab(theme.foreground, fresh))
    }

    fn cell(&self, row_ix: usize, col_ix: usize) -> Option<&Cell> {
        let index = col_ix.checked_sub(self.leading_columns())?;
        self.rows.get(row_ix)?.cells.get(index)
    }

    /// What a cell shows: a time as its age, a restart count with the age of a
    /// recent restart, an amount in a readable unit, and anything else as
    /// received.
    pub fn display_text(
        &self,
        row_ix: usize,
        col_ix: usize,
        now: DateTime<Utc>,
        cx: &App,
    ) -> String {
        if let Some(Cell::Restarts(restarts)) = self.cell(row_ix, col_ix)
            && let Some(recent) = recent_restarts_text(restarts, now)
        {
            return recent;
        }
        if let Some(Cell::Quantity(quantity)) = self.cell(row_ix, col_ix)
            && let Some(readable) = quantity.readable()
        {
            return readable;
        }
        let text = self.cell_text(row_ix, col_ix, cx);
        if self.is_timestamp_column(col_ix) {
            age(&text, now).unwrap_or(text)
        } else {
            text
        }
    }

    /// How a status or a recent restart is colored, or `None` for any other
    /// cell.
    pub fn cell_tone(&self, row_ix: usize, col_ix: usize) -> Option<Tone> {
        match self.cell(row_ix, col_ix)? {
            Cell::Empty => None,
            cell if self.is_status_column(col_ix) => Some(status_cell_tone(cell)),
            Cell::Restarts(restarts) => {
                recent_restarts_text(restarts, Utc::now()).map(|_| Tone::Warning)
            }
            _ => None,
        }
    }

    pub fn checked(&self) -> &HashSet<Arc<str>> {
        &self.checked
    }

    fn all_checked(&self) -> bool {
        !self.rows.is_empty() && self.checked.len() == self.rows.len()
    }

    fn click_checkbox(&mut self, row_ix: usize, shift: bool) {
        let Some(key) = self.rows.get(row_ix).map(|row| row.key.clone()) else {
            return;
        };
        if shift {
            let anchor = self
                .anchor
                .as_ref()
                .and_then(|anchor| self.rows.iter().position(|row| row.key == *anchor));
            if let Some(anchor) = anchor {
                let range = anchor.min(row_ix)..=anchor.max(row_ix);
                let keys = self.rows[range].iter().map(|row| row.key.clone());
                self.checked.extend(keys);
                return;
            }
            self.checked.insert(key.clone());
        } else if !self.checked.remove(&key) {
            self.checked.insert(key.clone());
        }
        self.anchor = Some(key);
    }

    pub fn click_header_checkbox(&mut self) {
        if self.all_checked() {
            self.checked.clear();
        } else {
            self.checked = self.rows.iter().map(|row| row.key.clone()).collect();
        }
    }

    fn drop_missing_rows(&mut self) {
        if !self.checked.is_empty() {
            self.checked = self
                .rows
                .iter()
                .filter(|row| self.checked.contains(&row.key))
                .map(|row| row.key.clone())
                .collect();
        }
        if let Some(anchor) = &self.anchor
            && !self.rows.iter().any(|row| row.key == *anchor)
        {
            self.anchor = None;
        }
    }

    fn render_row_checkbox(
        &self,
        row_ix: usize,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement + use<> {
        let checked = self
            .rows
            .get(row_ix)
            .is_some_and(|row| self.checked.contains(&row.key));
        let browser = self.browser.clone();
        div()
            .id(("row-check", row_ix))
            .size_full()
            .flex()
            .items_center()
            .child(display_only_checkbox(("row-check-box", row_ix), checked))
            // The checkbox's own click cannot see Shift.
            .on_click(cx.listener(move |table, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                table
                    .delegate_mut()
                    .click_checkbox(row_ix, event.modifiers().shift);
                cx.notify();
                let _ = browser.update(cx, |_, cx| cx.notify());
            }))
            .test_support()
    }

    fn render_row_actions(&self, row_ix: usize) -> impl IntoElement + use<> {
        let row = self.rows.get(row_ix).cloned();
        let browser = self.browser.clone();
        div()
            .size_full()
            .flex()
            .items_center()
            .pl_1()
            .gap_1()
            .children(row.into_iter().flat_map(|row| {
                let browser = browser.clone();
                self.actions.iter().map(move |&action| {
                    let action = action.for_row(&row);
                    let (browser, row) = (browser.clone(), row.clone());
                    Button::new((action.button_id(), row_ix))
                        .cursor_pointer()
                        .icon(action.icon())
                        .ghost()
                        .xsmall()
                        .tab_stop(false)
                        .tooltip(action.label())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = browser.update(cx, |browser, cx| {
                                browser.run_action(action, &row, cx);
                            });
                        })
                })
            }))
    }

    fn render_namespace(&self, row_ix: usize) -> AnyElement {
        let Some(namespace) = self
            .rows
            .get(row_ix)
            .and_then(|row| row.namespace.as_deref())
            .map(str::to_owned)
        else {
            return div().into_any_element();
        };
        let browser = self.browser.clone();
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(namespace.clone()),
            )
            .child(
                Button::new(("row-filter-namespace", row_ix))
                    .cursor_pointer()
                    .icon(IconName::Funnel)
                    .ghost()
                    .xsmall()
                    .flex_none()
                    .tab_stop(false)
                    .tooltip(t!("browser.filter_namespace").to_string())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = browser.update(cx, |browser, cx| {
                            browser.set_namespaces([namespace.clone()].into(), cx);
                        });
                    }),
            )
            .into_any_element()
    }

    /// The column's longest values by characters. A proportional font draws
    /// these close to the widest, and measuring only these keeps a fit cheap.
    fn longest_values(&self, col_ix: usize, cx: &App) -> Vec<String> {
        let mut longest: Vec<(usize, String)> = Vec::with_capacity(FIT_CANDIDATES + 1);
        let now = Utc::now();
        for row_ix in 0..self.rows.len() {
            let text = self.display_text(row_ix, col_ix, now, cx);
            let chars = text.chars().count();
            if longest.len() == FIT_CANDIDATES && chars <= longest[FIT_CANDIDATES - 1].0 {
                continue;
            }
            let at = longest.partition_point(|(other, _)| *other >= chars);
            longest.insert(at, (chars, text));
            longest.truncate(FIT_CANDIDATES);
        }
        longest.into_iter().map(|(_, text)| text).collect()
    }

    /// The widest of the column's header and its longest values.
    fn content_width(&self, col_ix: usize, window: &Window, cx: &App) -> Pixels {
        let header = header_width(&self.table_columns[col_ix], window, cx);
        if self.roles[col_ix] == ColumnRole::Containers {
            return self.containers_width(col_ix, window, cx).max(header);
        }
        let status = self.is_status_column(col_ix);
        let button = if self.roles[col_ix] == ColumnRole::Namespace {
            window.rem_size() * (ACTION_GAP_REMS + ACTION_BUTTON_REMS)
        } else {
            px(0.)
        };
        self.longest_values(col_ix, cx)
            .iter()
            .map(|text| value_width(text, status, window, cx) + button)
            .fold(header, Pixels::max)
    }

    /// The widest containers cell. Cells with equally many containers are
    /// equally wide, so each number is measured once.
    fn containers_width(&self, col_ix: usize, window: &Window, cx: &App) -> Pixels {
        let mut measured = HashSet::new();
        (0..self.rows.len())
            .filter_map(|row_ix| match self.cell(row_ix, col_ix) {
                Some(Cell::Containers(containers)) => Some(containers),
                _ => None,
            })
            .filter(|containers| measured.insert(containers.0.len()))
            .map(|containers| containers_width(containers, window, cx))
            .fold(px(0.), Pixels::max)
    }

    fn computed_cell(&self, column: usize, row: &Arc<Row>) -> Option<&str> {
        let cell = self.computed.get(&(column, row.key.clone()))?;
        Arc::ptr_eq(&cell.row, row).then_some(cell.text.as_str())
    }
}

impl TableDelegate for RowsDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.table_columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.table_columns[col_ix].clone()
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let key = self.sort_key(col_ix);
        // A time sorts by its age, so ascending puts the youngest first.
        let sort = match (self.is_timestamp_column(col_ix), sort) {
            (true, ColumnSort::Ascending) => ColumnSort::Descending,
            (true, ColumnSort::Descending) => ColumnSort::Ascending,
            (_, sort) => sort,
        };
        let browser = self.browser.clone();
        // This runs inside the table's update, so the query waits for it to end.
        cx.defer(move |cx| {
            let _ = browser.update(cx, |browser, cx| {
                let order = match (key, sort) {
                    (Some(key), ColumnSort::Ascending) => Some((key, SortDirection::Ascending)),
                    (Some(key), ColumnSort::Descending) => Some((key, SortDirection::Descending)),
                    _ => None,
                };
                browser.set_sort(order, cx);
            });
        });
    }

    fn visible_rows_changed(
        &mut self,
        visible_range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.visible = visible_range;
        let browser = self.browser.clone();
        cx.defer(move |cx| {
            let _ = browser.update(cx, |browser, cx| {
                browser.sync_selection(cx);
                browser.request_computed(cx);
            });
        });
    }

    fn fit_column(
        &mut self,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Option<Pixels> {
        let widths = self.roles.get(col_ix)?.widths()?;
        let content = self.content_width(col_ix, window, cx);
        Some(if self.auto_fit {
            content.min(px(widths.cap - 2. * CELL_PADDING))
        } else {
            content
        })
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix != SELECT_COLUMN {
            return div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(self.column(col_ix, cx).name.clone())
                .into_any_element();
        }
        let browser = self.browser.clone();
        div()
            .id("select-all")
            .cursor_pointer()
            .size_full()
            .flex()
            .items_center()
            .child(display_only_checkbox("select-all-box", self.all_checked()))
            .on_click(cx.listener(move |table, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                table.delegate_mut().click_header_checkbox();
                cx.notify();
                let _ = browser.update(cx, |_, cx| cx.notify());
            }))
            .test_support()
            .into_any_element()
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        div().id(("row", row_ix)).cursor_pointer()
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        match col_ix {
            SELECT_COLUMN => self.render_row_checkbox(row_ix, cx).into_any_element(),
            index if index == self.actions_column() => {
                self.render_row_actions(row_ix).into_any_element()
            }
            _ if self.roles[col_ix] == ColumnRole::Namespace => self.render_namespace(row_ix),
            _ => {
                match self.cell(row_ix, col_ix) {
                    Some(Cell::Containers(containers)) => {
                        return render_containers(row_ix, col_ix, containers, cx);
                    }
                    Some(Cell::Restarts(restarts)) => {
                        return render_restarts(row_ix, col_ix, restarts, cx);
                    }
                    Some(Cell::Quantity(quantity)) => {
                        if let Some(readable) = quantity.readable() {
                            return render_quantity(row_ix, col_ix, &quantity.text, readable);
                        }
                    }
                    Some(cell) if self.is_status_column(col_ix) && *cell != Cell::Empty => {
                        let id = SharedString::from(format!("issues-{row_ix}:{col_ix}"));
                        return status_badge(id, cell);
                    }
                    _ => {}
                }
                let text = self.cell_text(row_ix, col_ix, cx);
                let now = Utc::now();
                if self.is_timestamp_column(col_ix)
                    && let Some(age) = age(&text, now)
                {
                    let exact: SharedString = text.into();
                    div()
                        .id(SharedString::from(format!("age-{row_ix}:{col_ix}")))
                        .when_some(
                            self.created_color(row_ix, col_ix, now, cx),
                            |this, color| this.text_color(color),
                        )
                        .w_full()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(age)
                        .tooltip(move |window, cx| Tooltip::new(exact.clone()).build(window, cx))
                        .test_support()
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(text)
                        .into_any_element()
                }
            }
        }
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let Some(row) = self.rows.get(row_ix).cloned() else {
            return menu;
        };
        self.actions.iter().fold(menu, |menu, &action| {
            let action = action.for_row(&row);
            let (browser, row) = (self.browser.clone(), row.clone());
            menu.item(
                PopupMenuItem::new(action.label())
                    .icon(action.icon())
                    .on_click(move |_, _, cx| {
                        let _ = browser.update(cx, |browser, cx| {
                            browser.run_action(action, &row, cx);
                        });
                    }),
            )
        })
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        let Some(row) = self.rows.get(row_ix) else {
            return String::new();
        };
        let lead = self.leading_columns();
        let declared = self.columns.declared.len();
        match col_ix {
            SELECT_COLUMN => String::new(),
            index if index == self.actions_column() => String::new(),
            NAME_COLUMN => row.name.to_string(),
            index if index < lead => row.namespace.as_deref().unwrap_or_default().to_owned(),
            index if index - lead < declared => row
                .cells
                .get(index - lead)
                .map(|cell| cell.text().into_owned())
                .unwrap_or_default(),
            index => self
                .computed_cell(index - lead - declared, row)
                .unwrap_or(PENDING_CELL)
                .to_owned(),
        }
    }
}

fn namespace_kind(model: &Entity<ClusterModel>, context: &str, cx: &App) -> Option<ResourceKind> {
    let status = model.read(cx).status(context)?;
    status
        .resources
        .iter()
        .find(|kind| kind.group.is_empty() && kind.kind == "Namespace")
        .cloned()
}

pub enum BrowserEvent {
    Open(Arc<Row>),
    /// The user dismissed the open object from the table.
    Close,
    Logs(ObjectTarget),
    Shell(ObjectTarget),
    Forward(ObjectTarget),
    Edit(ObjectTarget),
    /// Asks before deleting, restarting, or running these objects.
    Confirm(Operation, Vec<ObjectTarget>),
}

impl EventEmitter<BrowserEvent> for ResourceBrowser {}

pub struct ResourceBrowser {
    key: ClusterKey,
    kind: ResourceKind,
    model: Entity<ClusterModel>,
    services: Arc<dyn ClusterServices>,
    view: View,
    /// Follows `view`. Replacing it stops following the old one.
    _snapshots: Task<()>,
    query: ViewQuery,
    table: Entity<TableState<RowsDelegate>>,
    filter: Entity<InputState>,
    labels: Entity<InputState>,
    /// Only namespaced kinds have one.
    namespaces: Option<Entity<NamespacePicker>>,
    /// The picker's choices, which are refreshed only when they differ.
    namespace_options: BTreeSet<String>,
    /// The cluster's namespaces, as far as the user may list them.
    cluster_namespaces: Vec<String>,
    /// Whether the cluster's namespaces are unavailable.
    namespaces_incomplete: bool,
    _namespace_view: Option<View>,
    snapshot: Arc<Snapshot>,
    selected: Option<Arc<str>>,
    /// Selection events still on their way from changes made here, not by the
    /// user. The table delivers them after the change that caused them returns.
    expected_selection_events: usize,
    label_error: Option<String>,
    computing: HashSet<(usize, Arc<str>)>,
    /// Computed values arrive outside any window update, and fitting their
    /// column needs one.
    window: AnyWindowHandle,
    /// Whether the columns have been fitted to the first rows.
    fitted: bool,
    /// The computed columns fitted to their first values.
    fitted_computed: HashSet<usize>,
    /// The widths last set here, which tell the user's resizes apart.
    applied: Vec<Pixels>,
    /// Columns the user has resized, which are never fitted automatically.
    user_sized: HashSet<usize>,
    _subscriptions: Vec<Subscription>,
}

impl ResourceBrowser {
    /// Opens a browser, or `None` if the cluster is not connected.
    pub fn open(
        key: &ClusterKey,
        kind: ResourceKind,
        columns: KindColumns,
        model: Entity<ClusterModel>,
        services: Arc<dyn ClusterServices>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let query = ViewQuery {
            namespaces: if kind.namespaced {
                model.read(cx).selected_namespaces(key)
            } else {
                BTreeSet::new()
            },
            ..Default::default()
        };
        let view = services.open_view(&key.context, &kind, query.clone())?;
        services.kind_opened(kind_ref(&kind));
        let key = key.clone();
        Some(cx.new(|cx| Self::new(key, kind, columns, model, services, view, query, window, cx)))
    }

    #[expect(clippy::too_many_arguments)]
    fn new(
        key: ClusterKey,
        kind: ResourceKind,
        columns: KindColumns,
        model: Entity<ClusterModel>,
        services: Arc<dyn ClusterServices>,
        view: View,
        query: ViewQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let actions = row_actions(&kind);
        let (table_columns, roles) = table_columns(&kind, &columns, window, cx);
        let applied = table_columns.iter().map(|column| column.width).collect();
        let delegate = RowsDelegate {
            rows: Vec::new(),
            table_columns,
            columns,
            namespaced: kind.namespaced,
            browser: cx.weak_entity(),
            computed: HashMap::new(),
            visible: 0..0,
            actions,
            checked: HashSet::new(),
            anchor: None,
            roles,
            auto_fit: false,
        };
        let ages = delegate.roles.contains(&ColumnRole::Timestamp);
        let table = cx.new(|cx| TableState::new(delegate, window, cx));
        if ages {
            let table = table.downgrade();
            cx.spawn(async move |_, cx| {
                loop {
                    cx.background_executor().timer(AGE_REFRESH).await;
                    if table.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            })
            .detach();
        }

        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("browser.filter").to_string()));
        let labels = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("browser.label_selector").to_string())
        });
        let mut subscriptions = vec![
            cx.subscribe(&table, Self::on_table_event),
            cx.subscribe(&filter, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.set_filter(&text, cx);
                }
            }),
            cx.subscribe(&labels, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.set_labels(&text, cx);
                }
            }),
        ];

        let mut snapshots = view.subscribe();
        let follow = cx.spawn_in(window, async move |this, cx| {
            Self::follow(&this, &mut snapshots, cx).await;
        });

        let namespaces = kind.namespaced.then(|| {
            let selected = query.namespaces.iter().cloned().collect::<Vec<_>>();
            let indices = (0..selected.len()).map(IndexPath::new).collect();
            let picker = cx.new(|cx| {
                ComboboxState::new(SearchableVec::new(selected), indices, window, cx)
                    .multiple(true)
                    .searchable(true)
            });
            subscriptions.push(cx.subscribe(
                &picker,
                |this, _, event: &ComboboxEvent<SearchableVec<String>>, cx| {
                    if let ComboboxEvent::Change(selected) = event {
                        this.set_namespaces(selected.iter().cloned().collect(), cx);
                    }
                },
            ));
            subscriptions.push(cx.subscribe_in(&model, window, Self::on_model_event));
            picker
        });
        let namespace_view = namespaces.as_ref().and_then(|_| {
            let kind = namespace_kind(&model, &key.context, cx)?;
            let view = services.open_view(&key.context, &kind, ViewQuery::default())?;
            let mut snapshots = view.subscribe();
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    let latest = snapshots.borrow_and_update().clone();
                    let applied = this.update_in(cx, |this, window, cx| {
                        this.apply_namespace_list(&latest, window, cx);
                    });
                    if applied.is_err() || snapshots.changed().await.is_err() {
                        return;
                    }
                }
            })
            .detach();
            Some(view)
        });

        Self {
            namespace_options: query.namespaces.clone(),
            namespaces_incomplete: namespace_view.is_none(),
            _namespace_view: namespace_view,
            cluster_namespaces: Vec::new(),
            key,
            kind,
            model,
            services,
            view,
            _snapshots: follow,
            query,
            table,
            filter,
            labels,
            namespaces,
            snapshot: Arc::default(),
            selected: None,
            expected_selection_events: 0,
            label_error: None,
            computing: HashSet::new(),
            window: window.window_handle(),
            fitted: false,
            fitted_computed: HashSet::new(),
            applied,
            user_sized: HashSet::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn kind(&self) -> &ResourceKind {
        &self.kind
    }

    pub fn table(&self) -> &Entity<TableState<RowsDelegate>> {
        &self.table
    }

    pub fn snapshot(&self) -> &Arc<Snapshot> {
        &self.snapshot
    }

    pub fn selected(&self) -> Option<&Arc<str>> {
        self.selected.as_ref()
    }

    /// The text of the label selector input.
    pub fn label_selector(&self, cx: &App) -> SharedString {
        self.labels.read(cx).value()
    }

    pub fn label_error(&self) -> Option<&str> {
        self.label_error.as_deref()
    }

    pub fn namespace_picker(&self) -> Option<&Entity<NamespacePicker>> {
        self.namespaces.as_ref()
    }

    pub fn namespace_options(&self) -> &BTreeSet<String> {
        &self.namespace_options
    }

    pub fn cluster_namespaces(&self) -> &[String] {
        &self.cluster_namespaces
    }

    pub fn namespaces_incomplete(&self) -> bool {
        self.namespaces_incomplete
    }

    /// Shows the same kind with other columns. The table keeps its columns and
    /// rows until every row has its new cells, and its filter, checked rows, and
    /// open object throughout.
    pub fn set_kind(
        &mut self,
        kind: ResourceKind,
        columns: KindColumns,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.query.clone();
        let Some(view) = self.services.open_view(&self.key.context, &kind, query) else {
            return;
        };
        self.kind = kind;
        let mut snapshots = view.subscribe();
        self._snapshots = cx.spawn_in(window, async move |this, cx| {
            if snapshots.wait_for(|latest| latest.synced).await.is_err() {
                return;
            }
            let switched = this.update_in(cx, |this, window, cx| {
                this.switch_columns(view, columns, window, cx);
            });
            if switched.is_err() {
                return;
            }
            Self::follow(&this, &mut snapshots, cx).await;
        });
    }

    /// Applies snapshots until the browser closes or their view ends.
    async fn follow(
        this: &WeakEntity<Self>,
        snapshots: &mut watch::Receiver<Arc<Snapshot>>,
        cx: &mut AsyncWindowContext,
    ) {
        loop {
            let latest = snapshots.borrow_and_update().clone();
            let applied = this.update_in(cx, |this, window, cx| {
                this.apply_snapshot(latest, window, cx);
            });
            if applied.is_err() || snapshots.changed().await.is_err() {
                return;
            }
        }
    }

    /// Replaces the view and the columns its rows have cells for. Widths the
    /// user chose and the sort stay on their columns.
    fn switch_columns(
        &mut self,
        view: View,
        columns: KindColumns,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut table_columns, roles) = table_columns(&self.kind, &columns, window, cx);
        let delegate = self.table.read(cx).delegate();
        let old_keys: Vec<SharedString> = delegate
            .table_columns
            .iter()
            .map(|column| column.key.clone())
            .collect();
        let sort = self.query.sort.and_then(|(key, direction)| {
            let key = match key {
                SortKey::Column(index) => {
                    let id = &delegate.columns.declared[index].spec.id;
                    SortKey::Column(columns.declared.iter().position(|c| c.spec.id == *id)?)
                }
                other => other,
            };
            Some((key, direction))
        });
        self.query.sort = sort;

        let mut user_sized = HashSet::new();
        for (index, column) in table_columns.iter_mut().enumerate() {
            if let Some(old) = old_keys.iter().position(|key| *key == column.key)
                && self.user_sized.contains(&old)
            {
                column.width = self.applied[old];
                user_sized.insert(index);
            }
        }
        self.user_sized = user_sized;
        self.applied = table_columns.iter().map(|column| column.width).collect();
        self.fitted = false;
        self.fitted_computed.clear();
        self.computing.clear();

        let lead = self.table.read(cx).delegate().leading_columns();
        let sorted = sort.map(|(key, direction)| {
            let index = match key {
                SortKey::Name => NAME_COLUMN,
                SortKey::Namespace => NAME_COLUMN + 1,
                SortKey::Column(index) => lead + index,
            };
            let ascending = direction == SortDirection::Ascending;
            // A time shows the sort of its age.
            let ascending = ascending != (roles[index] == ColumnRole::Timestamp);
            (index, ascending)
        });
        if let Some((index, ascending)) = sorted {
            table_columns[index].sort = Some(if ascending {
                ColumnSort::Ascending
            } else {
                ColumnSort::Descending
            });
        }
        self.table.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.table_columns = table_columns;
            delegate.columns = columns;
            delegate.roles = roles;
            delegate.computed.clear();
            table.refresh(cx);
        });
        self.view = view;
        self.apply_query(cx);
    }

    fn apply_query(&mut self, cx: &mut Context<Self>) {
        self.view.set_query(self.query.clone());
        cx.notify();
    }

    pub fn set_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        self.query.text = text.to_owned();
        self.apply_query(cx);
    }

    /// Applies a label selector. An unfinished one keeps the last valid filter
    /// and shows why, because it is usually still being typed.
    pub fn set_labels(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            self.query.labels = None;
            self.label_error = None;
        } else {
            match LabelSelector::parse(text) {
                Ok(selector) => {
                    self.query.labels = Some(selector);
                    self.label_error = None;
                }
                Err(error) => {
                    self.label_error =
                        Some(t!("browser.invalid_selector", error = error).to_string());
                }
            }
        }
        self.apply_query(cx);
    }

    /// Replaces the label selector, in its input too.
    pub fn show_labels(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.labels
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        self.set_labels(text, cx);
    }

    /// Selects namespaces for the whole cluster. This table follows the change
    /// the same way every other one does.
    pub fn set_namespaces(&mut self, selected: BTreeSet<String>, cx: &mut Context<Self>) {
        let key = self.key.clone();
        self.model
            .update(cx, |model, cx| model.set_namespaces(key, selected, cx));
    }

    pub fn set_sort(&mut self, sort: Option<(SortKey, SortDirection)>, cx: &mut Context<Self>) {
        self.query.sort = sort;
        self.apply_query(cx);
    }

    fn target(&self, row: &Row) -> ObjectTarget {
        ObjectTarget {
            kind: self.kind.clone(),
            namespace: row.namespace.as_deref().map(str::to_owned),
            name: row.name.to_string(),
        }
    }

    pub fn run_action(&mut self, action: RowAction, row: &Row, cx: &mut Context<Self>) {
        let target = self.target(row);
        cx.emit(match action {
            RowAction::Logs => BrowserEvent::Logs(target),
            RowAction::Shell => BrowserEvent::Shell(target),
            RowAction::Forward => BrowserEvent::Forward(target),
            RowAction::Edit => BrowserEvent::Edit(target),
            RowAction::Restart => BrowserEvent::Confirm(Operation::Restart, vec![target]),
            RowAction::Run => BrowserEvent::Confirm(Operation::Run, vec![target]),
            RowAction::Cordon => BrowserEvent::Confirm(Operation::Cordon, vec![target]),
            RowAction::Uncordon => BrowserEvent::Confirm(Operation::Uncordon, vec![target]),
            RowAction::Drain => BrowserEvent::Confirm(Operation::Drain, vec![target]),
            RowAction::Delete => BrowserEvent::Confirm(Operation::Delete, vec![target]),
        });
    }

    fn checked_targets(&self, cx: &App) -> Vec<ObjectTarget> {
        let delegate = self.table.read(cx).delegate();
        delegate
            .rows
            .iter()
            .filter(|row| delegate.checked.contains(&row.key))
            .map(|row| self.target(row))
            .collect()
    }

    pub fn clear_checked(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            table.delegate_mut().checked.clear();
            cx.notify();
        });
        cx.notify();
    }

    /// Unchecks objects that are gone, or going, though their rows may stay
    /// until the cluster finishes removing them.
    pub fn uncheck(&mut self, targets: &[ObjectTarget], cx: &mut Context<Self>) {
        let gone: HashSet<_> = targets
            .iter()
            .map(|target| (target.namespace.as_deref(), target.name.as_str()))
            .collect();
        self.table.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            let keys: Vec<_> = delegate
                .rows
                .iter()
                .filter(|row| gone.contains(&(row.namespace.as_deref(), &*row.name)))
                .map(|row| row.key.clone())
                .collect();
            for key in keys {
                delegate.checked.remove(&key);
            }
            cx.notify();
        });
        cx.notify();
    }

    /// Stops showing a row as open, so clicking it opens it again.
    pub fn clear_open(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.sync_selection(cx);
    }

    fn on_table_event(
        &mut self,
        table: Entity<TableState<RowsDelegate>>,
        event: &TableEvent,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, TableEvent::SelectRow(_) | TableEvent::ClearSelection)
            && self.expected_selection_events > 0
        {
            self.expected_selection_events -= 1;
            return;
        }
        match event {
            TableEvent::SelectRow(index) => {
                if let Some(row) = table.read(cx).delegate().rows.get(*index).cloned() {
                    self.selected = Some(row.key.clone());
                    cx.emit(BrowserEvent::Open(row));
                }
            }
            TableEvent::ClearSelection => {
                self.selected = None;
                cx.emit(BrowserEvent::Close);
            }
            TableEvent::ColumnWidthsChanged(widths) => {
                let resized = widths
                    .iter()
                    .zip(&self.applied)
                    .enumerate()
                    .filter(|(_, (width, applied))| width != applied)
                    .map(|(col_ix, _)| col_ix);
                self.user_sized.extend(resized);
                self.applied = widths.clone();
            }
            _ => {}
        }
    }

    /// Fits columns to their content, up to their caps, except those the
    /// user has resized.
    fn fit_columns(&mut self, columns: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let user_sized = &self.user_sized;
        self.applied = self.table.update(cx, |table, cx| {
            table.delegate_mut().auto_fit = true;
            for col_ix in columns.filter(|col_ix| !user_sized.contains(col_ix)) {
                table.fit_col(col_ix, window, cx);
            }
            table.delegate_mut().auto_fit = false;
            (0..table.delegate().table_columns.len())
                .filter_map(|col_ix| table.col_width(col_ix))
                .collect()
        });
    }

    fn computed_column(&self, index: usize, cx: &App) -> usize {
        let delegate = self.table.read(cx).delegate();
        delegate.leading_columns() + delegate.columns.declared.len() + index
    }

    fn apply_snapshot(
        &mut self,
        snapshot: Arc<Snapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let namespaces_changed = snapshot.namespaces != self.snapshot.namespaces;
        self.snapshot = snapshot.clone();
        self.table.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.rows = snapshot.rows.clone();
            delegate.drop_missing_rows();
            cx.notify();
        });
        if !self.fitted && !snapshot.rows.is_empty() {
            self.fitted = true;
            // Computed columns are fitted once their values arrive.
            let first_computed = self.computed_column(0, cx);
            self.fit_columns(NAME_COLUMN..first_computed, window, cx);
        }
        self.sync_selection(cx);
        self.request_computed(cx);
        if namespaces_changed {
            self.sync_namespace_picker(window, cx);
        }
        cx.notify();
    }

    fn apply_namespace_list(
        &mut self,
        snapshot: &Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.namespaces_incomplete = snapshot.denied.is_some();
        self.cluster_namespaces = snapshot
            .rows
            .iter()
            .map(|row| row.name.to_string())
            .collect();
        self.sync_namespace_picker(window, cx);
        cx.notify();
    }

    fn on_model_event(
        &mut self,
        model: &Entity<ClusterModel>,
        event: &ClusterModelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let ClusterModelEvent::NamespacesChanged(key) = event
            && *key == self.key
        {
            self.query.namespaces = model.read(cx).selected_namespaces(key);
            self.apply_query(cx);
            self.sync_namespace_picker(window, cx);
        }
    }

    /// Offers the cluster's namespaces, those in this kind, and the selection,
    /// so that a deleted namespace stays selected until the user removes it.
    /// The picker clears its search text when given a selection, so it gets one
    /// only if something differs. New options always need one, because it holds
    /// its selection by list position.
    fn sync_namespace_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.namespaces.clone() else {
            return;
        };
        let options: BTreeSet<String> = self
            .cluster_namespaces
            .iter()
            .chain(self.snapshot.namespaces.iter())
            .chain(&self.query.namespaces)
            .cloned()
            .collect();
        let new_options = options != self.namespace_options;
        let selected = &self.query.namespaces;
        picker.update(cx, |picker, cx| {
            if new_options {
                let items = options.iter().cloned().collect::<Vec<_>>();
                picker.set_items(SearchableVec::new(items), window, cx);
            }
            let shown: BTreeSet<String> = picker.selected_values().into_iter().collect();
            if new_options || shown != *selected {
                let values = selected.iter().cloned().collect::<Vec<_>>();
                picker.set_selected_values(&values, window, cx);
            }
        });
        self.namespace_options = options;
    }

    /// Puts the table's selection on the selected object. The table scrolls to
    /// whatever it selects, so an off-screen row is only remembered, and the
    /// view stays where the user put it.
    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected.clone();
        let expected = self.table.update(cx, |table, cx| {
            let delegate = table.delegate();
            let position = selected
                .as_ref()
                .and_then(|key| delegate.rows.iter().position(|row| row.key == *key));
            let on_screen = delegate.visible.is_empty()
                || position.is_some_and(|index| delegate.visible.contains(&index));
            match position.filter(|_| on_screen) {
                Some(index) if table.selected_row() != Some(index) => {
                    table.set_selected_row(index, cx);
                    1
                }
                None if table.selected_row().is_some() => {
                    table.clear_selection(cx);
                    1
                }
                _ => 0,
            }
        });
        self.expected_selection_events += expected;
    }

    /// Asks extensions for visible cells they have not answered. Each column is
    /// one batched background request, so a slow extension delays only its cells.
    fn request_computed(&mut self, cx: &mut Context<Self>) {
        let delegate = self.table.read(cx).delegate();
        if delegate.columns.computed.is_empty() {
            return;
        }
        let end = delegate.visible.end.min(delegate.rows.len());
        let start = delegate.visible.start.min(end);
        let visible: Vec<Arc<Row>> = delegate.rows[start..end].to_vec();
        let columns: Vec<ComputedColumn> = delegate.columns.computed.clone();

        for (index, column) in columns.into_iter().enumerate() {
            let delegate = self.table.read(cx).delegate();
            let wanted: Vec<Arc<Row>> = visible
                .iter()
                .filter(|row| delegate.computed_cell(index, row).is_none())
                .filter(|row| !self.computing.contains(&(index, row.key.clone())))
                .cloned()
                .collect();
            if wanted.is_empty() {
                continue;
            }
            self.computing
                .extend(wanted.iter().map(|row| (index, row.key.clone())));
            let targets = wanted.iter().map(|row| self.object_ref(row)).collect();
            let request = ExtensionRequest::ComputeColumn {
                column: column.id.clone(),
                targets,
            };
            let reply = self.services.extension(&column.extension, request);
            let window = self.window;
            cx.spawn(async move |this, cx| {
                let result = reply.await;
                let first = this.update(cx, |this, cx| {
                    for row in &wanted {
                        this.computing.remove(&(index, row.key.clone()));
                    }
                    let cells = match result {
                        Ok(ExtensionResponse::Cells { cells }) => cells,
                        // Failures show in the cell rather than retrying forever.
                        other => {
                            tracing::warn!(column = %column.id, ?other, "computed column failed");
                            vec![t!("browser.unavailable").to_string(); wanted.len()]
                        }
                    };
                    this.table.update(cx, |table, cx| {
                        let computed = &mut table.delegate_mut().computed;
                        for (row, text) in wanted.iter().zip(cells) {
                            let cell = ComputedCell {
                                row: row.clone(),
                                text,
                            };
                            computed.insert((index, row.key.clone()), cell);
                        }
                        cx.notify();
                    });
                    this.fitted_computed.insert(index)
                });
                if first.is_ok_and(|first| first) {
                    let _ = cx.update_window(window, |_, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            let col_ix = this.computed_column(index, cx);
                            this.fit_columns(col_ix..col_ix + 1, window, cx);
                        });
                    });
                }
            })
            .detach();
        }
    }

    fn object_ref(&self, row: &Row) -> ObjectRef {
        ObjectRef {
            cluster: ClusterRef(self.key.context.clone()),
            kind: kind_ref(&self.kind),
            namespace: row.namespace.as_deref().map(str::to_owned),
            name: row.name.to_string(),
        }
    }
}

impl Render for ResourceBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = &self.snapshot;
        let summary = if !snapshot.synced {
            t!("common.loading").to_string()
        } else if snapshot.rows.len() == snapshot.total {
            t!("browser.objects", count = snapshot.total).to_string()
        } else {
            t!(
                "browser.objects_filtered",
                shown = snapshot.rows.len(),
                total = snapshot.total
            )
            .to_string()
        };
        let denied = snapshot.denied.clone();
        let muted = cx.theme().muted_foreground;
        let table = self.table.read(cx);
        let checked = table.delegate().checked.len();
        let scroll = table.vertical_scroll_handle.clone();
        div()
            .id("resource-browser")
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(
                        Input::new(&self.filter).prefix(Icon::new(IconName::Funnel).xsmall()),
                    ))
                    .child(
                        div().flex_1().child(
                            Input::new(&self.labels).prefix(Icon::new(IconName::Tag).xsmall()),
                        ),
                    )
                    .children(self.namespaces.as_ref().map(|picker| {
                        let picker = Combobox::new(picker)
                            .cursor_pointer()
                            .placeholder(t!("browser.all_namespaces").to_string())
                            .search_placeholder(t!("browser.search_namespaces").to_string())
                            .cleanable(true)
                            .when(self.namespaces_incomplete, |this| {
                                this.footer(|_, _| {
                                    div()
                                        .id("namespaces-incomplete")
                                        .p_2()
                                        .text_xs()
                                        .child(t!("browser.namespaces_incomplete").to_string())
                                        .test_support()
                                })
                            });
                        div()
                            .id("namespace-picker")
                            .flex_1()
                            .child(picker)
                            .test_support()
                    })),
            )
            .children(self.label_error.clone().map(|error| {
                div()
                    .id("label-error")
                    .text_xs()
                    .child(error)
                    .test_support()
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("resource-summary")
                            .text_xs()
                            .text_color(muted)
                            .child(summary)
                            .test_support(),
                    )
                    .when(checked > 0, |this| {
                        this.child(
                            div()
                                .id("checked-count")
                                .text_xs()
                                .child(t!("browser.checked", count = checked).to_string())
                                .test_support(),
                        )
                        .children(kind_operations(&self.kind).iter().map(|&operation| {
                            let (id, label) = match operation {
                                Operation::Run => ("run-checked", t!("browser.run_checked")),
                                Operation::Cordon => {
                                    ("cordon-checked", t!("browser.cordon_checked"))
                                }
                                Operation::Uncordon => {
                                    ("uncordon-checked", t!("browser.uncordon_checked"))
                                }
                                Operation::Drain => ("drain-checked", t!("browser.drain_checked")),
                                _ => ("restart-checked", t!("browser.restart_checked")),
                            };
                            Button::new(id)
                                .cursor_pointer()
                                .icon(operation.icon())
                                .xsmall()
                                .label(label.to_string())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.emit(BrowserEvent::Confirm(
                                        operation,
                                        this.checked_targets(cx),
                                    ));
                                }))
                        }))
                        .child(
                            Button::new("delete-checked")
                                .cursor_pointer()
                                .icon(IconName::Trash)
                                .xsmall()
                                .label(t!("browser.delete_checked").to_string())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.emit(BrowserEvent::Confirm(
                                        Operation::Delete,
                                        this.checked_targets(cx),
                                    ));
                                })),
                        )
                        .child(
                            Button::new("clear-checked")
                                .cursor_pointer()
                                .ghost()
                                .xsmall()
                                .label(t!("browser.clear_checked").to_string())
                                .on_click(cx.listener(|this, _, _, cx| this.clear_checked(cx))),
                        )
                    }),
            )
            .children(denied.map(|reason| {
                div()
                    .id("access-denied")
                    .child(t!("browser.access_denied", reason = reason).to_string())
                    .test_support()
            }))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    // The table passes Escape on when the open row is off screen.
                    .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            cx.emit(BrowserEvent::Close);
                        }
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(DataTable::new(&self.table).scrollbar_visible(false, true)),
                    )
                    // The table draws its scrollbar over its last column, which
                    // is the row actions, so this one sits beside it.
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .h_full()
                            .w(Scrollbar::width())
                            .child(div().flex_none().h(Size::default().table_row_height()))
                            .child(
                                div()
                                    .id("table-scrollbar")
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .child(
                                        Scrollbar::vertical(&scroll)
                                            .viewport_from_layout()
                                            .mode(ScrollbarMode::Always),
                                    )
                                    .test_support(),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use kubepulse_cluster::PrinterColumn;
    use kubepulse_extension_api::{ColumnContribution, ColumnSource, Contributions, KindRef};
    use kubepulse_extension_host::ContributionSet;

    use super::{ColumnRole::*, ResourceKind, column_roles};
    use crate::columns::columns_for;

    fn kind(group: &str, name: &str, printer_columns: Vec<PrinterColumn>) -> ResourceKind {
        ResourceKind {
            group: group.to_owned(),
            version: "v1".into(),
            kind: name.to_owned(),
            plural: format!("{}s", name.to_lowercase()),
            namespaced: true,
            verbs: vec!["list".into()],
            printer_columns,
        }
    }

    fn contributed(group: &str, kind: &str, columns: &[(&str, ColumnSource)]) -> ContributionSet {
        let columns = columns
            .iter()
            .map(|(title, source)| ColumnContribution {
                id: title.to_lowercase(),
                title: (*title).to_owned(),
                kind: KindRef::new(group, kind),
                source: source.clone(),
            })
            .collect();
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

    fn path(path: &str) -> ColumnSource {
        ColumnSource::Path { path: path.into() }
    }

    #[test]
    fn pod_columns_get_their_roles() {
        let set = contributed(
            "",
            "Pod",
            &[
                (
                    "Status",
                    ColumnSource::Status {
                        paths: vec![".status.phase".into()],
                    },
                ),
                ("Node", path(".spec.nodeName")),
                ("Risk", ColumnSource::Computed),
            ],
        );
        let columns = columns_for(&kind("", "Pod", vec![]), &set);
        assert_eq!(
            column_roles(true, &columns),
            [
                Control, Name, Namespace, Status, Text, Timestamp, Text, Control
            ]
        );
    }

    #[test]
    fn a_time_path_is_a_timestamp() {
        let set = contributed(
            "batch",
            "CronJob",
            &[
                ("Schedule", path(".spec.schedule")),
                ("Last run", path(".status.lastScheduleTime")),
            ],
        );
        let columns = columns_for(&kind("batch", "CronJob", vec![]), &set);
        assert_eq!(
            column_roles(true, &columns),
            [
                Control, Name, Namespace, Text, Timestamp, Timestamp, Control
            ]
        );
    }

    #[test]
    fn printer_columns_of_a_cluster_scoped_kind_get_their_roles() {
        let printer = [
            ("Phase", ".status.phase"),
            ("Size", ".spec.size"),
            ("Ready since", ".status.readyTime"),
        ]
        .map(|(name, path)| PrinterColumn {
            name: name.into(),
            path: path.into(),
        })
        .to_vec();
        let columns = columns_for(
            &kind("example.com", "Widget", printer),
            &ContributionSet::default(),
        );
        assert_eq!(
            column_roles(false, &columns),
            [Control, Name, Status, Text, Timestamp, Timestamp, Control]
        );
    }
}
