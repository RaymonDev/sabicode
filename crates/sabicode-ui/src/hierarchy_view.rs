//! Call and type hierarchy in the References view, ported from
//! `reference/vscode/extensions/references-view/src/{calls,types}/` (the tree model) and
//! `reference/vscode/src/vs/workbench/contrib/{callHierarchy,typeHierarchy}/` (prepare / resolve):
//! `Shift+Alt+H` shows the callers of the symbol at the caret; the view toggles incoming ↔ outgoing
//! calls (supertypes ↔ subtypes for types) and expands lazily.

use crate::palette::{tc, tca};
use super::*;
use lang_features::{LangReq, Source};
use sabicode_lsp::features::{self as lf, HierarchyItem};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HierKind {
    CallIncoming,
    CallOutgoing,
    TypeSuper,
    TypeSub,
}

impl HierKind {
    fn is_call(self) -> bool {
        matches!(self, Self::CallIncoming | Self::CallOutgoing)
    }

    fn flipped(self) -> Self {
        match self {
            Self::CallIncoming => Self::CallOutgoing,
            Self::CallOutgoing => Self::CallIncoming,
            Self::TypeSuper => Self::TypeSub,
            Self::TypeSub => Self::TypeSuper,
        }
    }

    /// LSP method and the extension host direction name.
    fn children(self) -> (&'static str, &'static str) {
        match self {
            Self::CallIncoming => ("callHierarchy/incomingCalls", "callIncoming"),
            Self::CallOutgoing => ("callHierarchy/outgoingCalls", "callOutgoing"),
            Self::TypeSuper => ("typeHierarchy/supertypes", "typeSupertypes"),
            Self::TypeSub => ("typeHierarchy/subtypes", "typeSubtypes"),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::CallIncoming => "Callers Of",
            Self::CallOutgoing => "Calls From",
            Self::TypeSuper => "Supertypes Of",
            Self::TypeSub => "Subtypes Of",
        }
    }
}

pub struct HNode {
    pub item: HierarchyItem,
    pub source: Source,
    pub depth: usize,
    pub children: Option<Vec<usize>>,
    pub expanded: bool,
}

#[derive(Default)]
pub struct HierarchyState {
    pub kind: Option<HierKind>,
    pub nodes: Vec<HNode>,
    pub roots: Vec<usize>,
    pub generation: u64,
    prepared: bool,
}

impl SabiWorkbench {
    /// `editor.showCallHierarchy` / `showIncomingCalls` / `showOutgoingCalls` / `showTypeHierarchy` /
    /// `showSupertypes` / `showSubtypes`.
    pub fn hierarchy_start(&mut self, kind: HierKind) {
        let Some((lsp, ext)) = self.lang_position_params() else { return };
        let (method, cap, ext_kind) = if kind.is_call() {
            ("textDocument/prepareCallHierarchy", "callHierarchyProvider", "callHierarchy")
        } else {
            ("textDocument/prepareTypeHierarchy", "typeHierarchyProvider", "typeHierarchy")
        };
        let generation = self.lang.generation();
        self.lang.hier = HierarchyState { kind: Some(kind), generation, ..Default::default() };
        if self.lang_send(Some((method, cap, lsp)), Some((ext_kind, ext)), LangReq::HierarchyPrepare(generation)) == 0 {
            self.status_message = if kind.is_call() { "No call hierarchy provider for this file." } else { "No type hierarchy provider for this file." }.into();
            self.lang.hier.kind = None;
            return;
        }
        self.active_activity = ActivityView::References;
        self.sidebar_visible = true;
    }

    fn hierarchy_fetch(&mut self, node: usize) {
        let Some(kind) = self.lang.hier.kind else { return };
        let (method, direction) = kind.children();
        let generation = self.lang.hier.generation;
        let Some(n) = self.lang.hier.nodes.get(node) else { return };
        let req = LangReq::HierarchyChildren { generation, node };
        match n.source.clone() {
            Source::Lsp(server) => {
                let mut item = n.item.raw.clone();
                if let Value::Object(o) = &mut item {
                    o.remove("$cache");
                }
                if let Some(c) = self.lsp.client_by_name(&server) {
                    let id = c.request_raw(method, json!({ "item": item }));
                    self.lang.lsp_pending_insert(server, id, req);
                }
            }
            Source::Ext => {
                let cache = n.item.raw.get("$cache").cloned().unwrap_or(Value::Null);
                if let Some(h) = &self.xh.host {
                    let id = h.request("hierarchy", json!({ "item": cache, "direction": direction }));
                    self.xf.pending.insert(id, exthost_features::FeatureRequest::Lang(req));
                }
            }
        }
    }

    pub fn hierarchy_response(&mut self, req: LangReq, source: Source, result: Value) {
        match req {
            LangReq::HierarchyPrepare(g) if g == self.lang.hier.generation && !self.lang.hier.prepared => {
                let items = lf::parse_hierarchy_items(&result);
                if items.is_empty() {
                    return;
                }
                self.lang.hier.prepared = true;
                for item in items {
                    let idx = self.lang.hier.nodes.len();
                    self.lang.hier.nodes.push(HNode { item, source: source.clone(), depth: 0, children: None, expanded: true });
                    self.lang.hier.roots.push(idx);
                    self.hierarchy_fetch(idx);
                }
            }
            LangReq::HierarchyChildren { generation, node } if generation == self.lang.hier.generation => {
                let items = lf::parse_hierarchy_items(&result);
                let depth = self.lang.hier.nodes.get(node).map(|n| n.depth + 1).unwrap_or(1);
                let mut kids = Vec::new();
                for item in items {
                    kids.push(self.lang.hier.nodes.len());
                    self.lang.hier.nodes.push(HNode { item, source: source.clone(), depth, children: None, expanded: false });
                }
                if let Some(n) = self.lang.hier.nodes.get_mut(node) {
                    n.children = Some(kids);
                }
            }
            _ => {}
        }
    }

    /// Switches incoming ↔ outgoing (supertypes ↔ subtypes), keeping the root items.
    fn hierarchy_flip(&mut self) {
        let Some(kind) = self.lang.hier.kind else { return };
        let roots: Vec<HNode> = self
            .lang
            .hier
            .roots
            .iter()
            .filter_map(|&i| self.lang.hier.nodes.get(i))
            .map(|n| HNode { item: n.item.clone(), source: n.source.clone(), depth: 0, children: None, expanded: true })
            .collect();
        let generation = self.lang.generation();
        self.lang.hier = HierarchyState { kind: Some(kind.flipped()), generation, prepared: true, roots: (0..roots.len()).collect(), nodes: roots };
        for i in 0..self.lang.hier.nodes.len() {
            self.hierarchy_fetch(i);
        }
    }

    fn hierarchy_rows(&self, idx: usize, out: &mut Vec<usize>) {
        out.push(idx);
        if let Some(n) = self.lang.hier.nodes.get(idx)
            && n.expanded
            && let Some(kids) = &n.children
        {
            for &k in kids {
                self.hierarchy_rows(k, out);
            }
        }
    }

    /// The References viewlet: title, direction toggle, and the lazily expanded tree.
    pub fn render_hierarchy_viewlet(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(kind) = self.lang.hier.kind else {
            return div().p(px(12.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("No results.");
        };
        let root_name = self.lang.hier.roots.first().and_then(|&i| self.lang.hier.nodes.get(i)).map(|n| n.item.name.clone()).unwrap_or_default();
        let mut order = Vec::new();
        for &r in &self.lang.hier.roots {
            self.hierarchy_rows(r, &mut order);
        }
        let header = div()
            .h(px(22.0))
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_size(px(11.0))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(tc(0xCCCCCC))
            .child(SharedString::from(format!("{} '{}'", kind.title(), root_name).to_uppercase()))
            .child(
                div()
                    .w(px(22.0))
                    .h(px(22.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                    .child(debug_view_icon(if kind.is_call() { "arrow-swap" } else { "type-hierarchy" }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.hierarchy_flip();
                            cx.notify();
                        }),
                    ),
            );
        let rows = order.into_iter().filter_map(|i| {
            let n = self.lang.hier.nodes.get(i)?;
            let has_kids = n.children.as_ref().is_none_or(|k| !k.is_empty());
            let (path, (line, col)) = (n.item.path.clone(), n.item.selection_range.0);
            let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            Some(
                div()
                    .h(px(22.0))
                    .pl(px(8.0 + n.depth as f32 * 12.0))
                    .pr(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(13.0))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                    .child(
                        div()
                            .w(px(16.0))
                            .flex_shrink_0()
                            .children(has_kids.then(|| codicon(if n.expanded { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT }, 16.0)))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let fetch = match this.lang.hier.nodes.get_mut(i) {
                                        Some(n) => {
                                            n.expanded = !n.expanded;
                                            n.expanded && n.children.is_none()
                                        }
                                        None => false,
                                    };
                                    if fetch {
                                        this.hierarchy_fetch(i);
                                    }
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(div().flex_shrink_0().text_color(rgba(n.item.kind.icon_color().to_u32())).child(codicon(n.item.kind.codicon(), 16.0)))
                    .child(div().flex_shrink_0().text_color(tc(0xCCCCCC)).child(SharedString::from(n.item.name.clone())))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(12.0))
                            .text_color(tc(0x9D9D9D))
                            .child(SharedString::from(if n.item.detail.is_empty() { file } else { format!("{} · {file}", n.item.detail) })),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.open_file_at_location(&path, line, col);
                            cx.notify();
                        }),
                    ),
            )
        });
        div()
            .id("hierarchy-view")
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(header)
            .children(rows)
            .into_any_element()
            .pipe_div()
    }
}

/// Wraps an element into a `Div` (the sidebar slots take `Div`s).
trait PipeDiv {
    fn pipe_div(self) -> gpui::Div;
}

impl PipeDiv for gpui::AnyElement {
    fn pipe_div(self) -> gpui::Div {
        div().flex_1().min_h(px(0.0)).flex().flex_col().child(self)
    }
}
