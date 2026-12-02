//! Secondary Sidebar (`auxiliaryBarPart.ts`) and Zen Mode (`layout.ts`),
//! ported from `reference/vscode/src/vs/workbench/browser/parts/auxiliarybar/` and `layout.ts`.
//!
//! - **Secondary Side Bar**: right-hand auxiliary sidebar hosting **Outline**, **Timeline**, or
//!   **References** alongside Explorer/Search/Git, resizable via its left sash, toggled via
//!   `Ctrl+Alt+B` (`workbench.action.toggleAuxiliaryBar`), the titlebar icon, or View > Appearance.
//! - **Zen Mode**: distraction-free editing (`Ctrl+K Z` / `workbench.action.toggleZenMode`,
//!   `Esc Esc` to exit) saving and restoring sidebar, secondary sidebar, panel, fullscreen, and
//!   applying `zenMode.hideActivityBar`, `zenMode.hideStatusBar`, `zenMode.hideLineNumbers`,
//!   `zenMode.showTabs`, `zenMode.centerLayout`, and `zenMode.fullScreen`.

use std::time::{Duration, Instant};

use gpui::{Context, MouseButton, SharedString, div, prelude::*, px, rgba};

use crate::palette::tca;
use crate::{InputFocus, SabiWorkbench, SashDrag, SashKind, codicon, codicons};

/// Which view is currently active inside the Secondary Side Bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SecondaryView {
    #[default]
    Outline,
    Timeline,
    References,
}

impl SecondaryView {
    pub fn label(self) -> &'static str {
        match self {
            Self::Outline => "OUTLINE",
            Self::Timeline => "TIMELINE",
            Self::References => "REFERENCES",
        }
    }

    pub fn all() -> [Self; 3] {
        [Self::Outline, Self::Timeline, Self::References]
    }
}

/// Snapshot of workbench chrome saved when entering Zen Mode so exiting restores everything cleanly.
#[derive(Debug, Clone, Copy)]
pub struct ZenModeSnapshot {
    pub sidebar_visible: bool,
    pub secondary_sidebar_visible: bool,
    pub panel_visible: bool,
    pub centered_layout: bool,
    pub entered_fullscreen: bool,
}

impl SabiWorkbench {
    pub(crate) fn is_zen_mode(&self) -> bool {
        self.zen_mode.is_some()
    }

    pub(crate) fn zen_hides_activity_bar(&self) -> bool {
        self.zen_mode.is_some()
            && self.config.get_bool("zenMode.hideActivityBar").unwrap_or(true)
    }

    pub(crate) fn zen_hides_status_bar(&self) -> bool {
        self.zen_mode.is_some()
            && self.config.get_bool("zenMode.hideStatusBar").unwrap_or(true)
    }

    pub(crate) fn zen_hides_line_numbers(&self) -> bool {
        self.zen_mode.is_some()
            && self.config.get_bool("zenMode.hideLineNumbers").unwrap_or(true)
    }

    pub(crate) fn zen_hides_tabs(&self) -> bool {
        self.zen_mode.is_some()
            && self
                .config
                .get_str("zenMode.showTabs")
                .as_deref()
                .unwrap_or("multiple")
                == "none"
    }

    pub(crate) fn is_centered_editor_layout(&self) -> bool {
        self.centered_layout
            || (self.zen_mode.is_some()
                && self.config.get_bool("zenMode.centerLayout").unwrap_or(true))
    }

    /// Toggles Zen Mode (`Ctrl+K Z` / `workbench.action.toggleZenMode`).
    pub(crate) fn toggle_zen_mode(&mut self, cx: &mut Context<Self>) {
        if let Some(snap) = self.zen_mode.take() {
            self.sidebar_visible = snap.sidebar_visible;
            self.secondary_sidebar_visible = snap.secondary_sidebar_visible;
            self.panel_visible = snap.panel_visible;
            self.centered_layout = snap.centered_layout;
            self.zen_last_esc = None;
            if snap.entered_fullscreen
                && self.menubar.fullscreen
                && let Some(window) = self.files.window
            {
                let _ = cx.update_window(window, |_, w, _| w.toggle_fullscreen());
            }
            self.status_message = "Exited Zen Mode.".into();
        } else {
            let want_fs = self.config.get_bool("zenMode.fullScreen").unwrap_or(true);
            let entered_fullscreen = want_fs && !self.menubar.fullscreen;
            self.zen_mode = Some(ZenModeSnapshot {
                sidebar_visible: self.sidebar_visible,
                secondary_sidebar_visible: self.secondary_sidebar_visible,
                panel_visible: self.panel_visible,
                centered_layout: self.centered_layout,
                entered_fullscreen,
            });
            self.sidebar_visible = false;
            self.secondary_sidebar_visible = false;
            self.panel_visible = false;
            if self.config.get_bool("zenMode.centerLayout").unwrap_or(true) {
                self.centered_layout = true;
            }
            if entered_fullscreen && let Some(window) = self.files.window {
                let _ = cx.update_window(window, |_, w, _| w.toggle_fullscreen());
            }
            self.status_message = "Zen Mode — press Esc twice or Ctrl+K Z to exit.".into();
        }
    }

    /// Handles double-Escape within 600ms to exit Zen Mode cleanly (VS Code `zenMode` behavior).
    pub(crate) fn handle_zen_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.zen_mode.is_none() {
            return false;
        }
        let now = Instant::now();
        if let Some(prev) = self.zen_last_esc
            && now.duration_since(prev) <= Duration::from_millis(600)
        {
            self.zen_last_esc = None;
            self.toggle_zen_mode(cx);
            return true;
        }
        self.zen_last_esc = Some(now);
        false
    }

    /// Toggles Secondary Side Bar (`Ctrl+Alt+B` / `workbench.action.toggleAuxiliaryBar`).
    pub(crate) fn toggle_secondary_sidebar(&mut self) {
        self.secondary_sidebar_visible = !self.secondary_sidebar_visible;
    }

    /// Renders the right-hand Secondary Side Bar (`auxiliaryBarPart.ts`) + its left resize sash.
    pub(crate) fn render_secondary_sidebar(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.secondary_sidebar_visible {
            return None;
        }
        let side_bg = self.c("sideBar.background", 0x181818);
        let side_fg = self.c("sideBar.foreground", 0xCCCCCC);
        let border_col = self.c("sideBar.border", 0x2B2B2B);
        let act_border = self.c("activityBar.activeBorder", 0x0078D4);
        let sash_hover = self.c("sash.hoverBorder", 0x0078D4);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let hover_bg = self.c("list.hoverBackground", 0x2A2D2E);
        let active_view = self.secondary_sidebar_view;
        let sash_active = self.sash_drag.is_some_and(|d| d.kind == SashKind::SecondarySidebar);

        let body: gpui::Div = match active_view {
            SecondaryView::Outline => self.render_outline_body(cx),
            SecondaryView::Timeline => self.render_timeline_body(cx),
            SecondaryView::References => self.render_hierarchy_viewlet(cx),
        };

        Some(
            div()
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_row()
                // Left resize sash for the Secondary Side Bar
                .child(
                    div()
                        .w(px(4.0))
                        .ml(px(-2.0))
                        .mr(px(-2.0))
                        .h_full()
                        .flex_shrink_0()
                        .cursor_col_resize()
                        .bg(if sash_active { sash_hover } else { tca(0x00000000) })
                        .hover(move |s| s.bg(sash_hover))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.sash_drag = Some(SashDrag {
                                    kind: SashKind::SecondarySidebar,
                                    start_pos: f32::from(ev.position.x),
                                    start_val: this.secondary_sidebar_width,
                                });
                                cx.notify();
                            }),
                        ),
                )
                .child(
                    div()
                        .w(px(self.secondary_sidebar_width))
                        .h_full()
                        .flex_shrink_0()
                        .bg(side_bg)
                        .text_color(side_fg)
                        .border_l_1()
                        .border_color(border_col)
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        // 35px Auxiliary Bar Title & View Switcher
                        .child(
                            div()
                                .h(px(35.0))
                                .w_full()
                                .flex_shrink_0()
                                .px(px(8.0))
                                .border_b_1()
                                .border_color(border_col)
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(10.0))
                                        .h_full()
                                        .children(SecondaryView::all().into_iter().map(|view| {
                                            let selected = view == active_view;
                                            div()
                                                .h_full()
                                                .flex()
                                                .items_center()
                                                .text_size(px(11.0))
                                                .text_color(if selected { side_fg } else { muted })
                                                .border_b_2()
                                                .border_color(if selected { act_border } else { side_bg })
                                                .hover(move |s| s.text_color(side_fg).cursor_pointer())
                                                .child(view.label())
                                                .on_mouse_up(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        this.secondary_sidebar_view = view;
                                                        if view == SecondaryView::Timeline {
                                                            this.refresh_timeline_for_active(cx);
                                                        }
                                                        cx.notify();
                                                    }),
                                                )
                                        })),
                                )
                                .child(
                                    div()
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(px(3.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(move |s| s.bg(hover_bg).cursor_pointer())
                                        .child(codicon(codicons::CLOSE, 14.0))
                                        .on_mouse_up(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.secondary_sidebar_visible = false;
                                                cx.notify();
                                            }),
                                        ),
                                ),
                        )
                        .child(body),
                ),
        )
    }

    /// Reusable live Document Outline list used in both Explorer's OUTLINE section and the Secondary Side Bar.
    pub(crate) fn render_outline_body(&self, cx: &mut Context<Self>) -> gpui::Div {
        let fg = self.c("sideBar.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let hover_bg = self.c("list.hoverBackground", 0x2A2D2E);
        let syms = self.active_document_symbols();
        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .id("secondary-outline-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .py(px(4.0))
                    .children(syms.is_empty().then(|| {
                        div()
                            .px(px(14.0))
                            .py(px(8.0))
                            .text_size(px(12.0))
                            .text_color(muted)
                            .child("No symbols found in the active editor.")
                    }))
                    .children(syms.into_iter().map(|sym| {
                        let target_line = sym.line;
                        let target_col = sym.column;
                        let icon_col = sym.kind.icon_color();
                        div()
                            .h(px(22.0))
                            .w_full()
                            .px(px(12.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .text_color(fg)
                            .hover(move |s| s.bg(hover_bg).cursor_pointer())
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(tab) = this.active_tab_mut() {
                                        tab.reveal_line_column(target_line, target_col);
                                    }
                                    this.input_focus = InputFocus::Editor;
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(rgba(icon_col.to_u32()))
                                    .child(codicon(sym.kind.codicon(), 14.0)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(sym.name)),
                            )
                    })),
            )
    }
}
