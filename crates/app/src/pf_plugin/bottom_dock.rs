//! PF 插件——底部停靠条（契约 v7，90-11）：VSCode 终端形态的右下命令窗。
//!
//! 归属与边界：容器开合/高度/激活页归宿主（layout.pf_bottom_*，persist_ui
//! 落盘），内容 = 同一 `plugin_panel_view` 解释器；`dock="bottom"` 的插件
//! 不占左 dock，状态栏 tab 点击路由见 [`Chat::open_plugin_dock`]。终端本体
//! 与键盘见 host_terminal.rs。

use gpui::{div, prelude::*, px, rgb};

use super::*;
use crate::appearance::theme::theme as T;

impl Chat {
    /// bottom 面板插件表（状态栏 tab 过滤 + 底部条页签共用）。
    pub(crate) fn bottom_plugins(&self) -> Vec<usize> {
        self.plugins
            .plugins
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.disabled && e.manifest.bottom_panel().is_some())
            .map(|(i, _)| i)
            .collect()
    }

    /// 底部停靠条开/关/切换某插件页（状态栏 tab 与页签头共用）。首开懒
    /// 加载（onPanelOpen → render → 缓存，与左 dock 同链）。
    pub(crate) fn toggle_bottom_dock(&mut self, ix: usize, cx: &mut gpui::Context<Self>) {
        if self.plugins.plugins.get(ix).is_none_or(|e| e.disabled) {
            return;
        }
        let pkg = self.plugins.plugins[ix].manifest.pkg.clone();
        if self.layout.pf_bottom_open && self.layout.pf_bottom_active.as_deref() == Some(&pkg) {
            // 点当前页 = 收起
            self.layout.pf_bottom_open = false;
        } else {
            let first_open = !self.layout.pf_bottom_open;
            self.layout.pf_bottom_open = true;
            self.layout.pf_bottom_active = Some(pkg);
            // 广播「面板打开首拍」语义（与左 dock 同款）；首开才懒加载
            broadcast::reset(&mut self.plugins);
            if first_open {
                self.plugin_refresh(ix, cx);
            }
        }
        self.persist_ui();
        cx.notify();
    }

    /// 底部停靠条本体；收起/无插件 = None（调用方不插容器）。
    pub(crate) fn pf_bottom_dock(
        &self,
        weak: &gpui::WeakEntity<Self>,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let t = T();
        let open = self.layout.pf_bottom_open;
        let btm = self.bottom_plugins();
        if !open || btm.is_empty() {
            return None;
        }
        let active_pkg = self.layout.pf_bottom_active.clone().or_else(|| {
            // 记忆页失效（卸载/停用）→ 回第一页
            self.plugins
                .plugins
                .get(*btm.first()?)
                .map(|e| e.manifest.pkg.clone())
        });
        let mut header = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .pl(px(10.))
            .pr(px(4.));
        for ix in btm {
            let entry = &self.plugins.plugins[ix];
            let pkg = entry.manifest.pkg.clone();
            let title = match entry.manifest.bottom_panel() {
                Some(p) => {
                    let s = super::manifest::pick_lang(&p.title_zh, &entry.manifest.title_en);
                    s
                }
                None => continue,
            };
            let sel = active_pkg.as_deref() == Some(&pkg);
            let weak = weak.clone();
            header = header.child(
                div()
                    .id(SharedString::from(format!("pf-bottom-tab-{ix}")))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(crate::ui::tokens::radius::CTRL))
                    .cursor_pointer()
                    .text_size(crate::appearance::ui_size(12.))
                    .text_color(rgb(if sel { t.text } else { t.text_muted }))
                    .hover(|s| s.bg(rgb(t.bg_hover)))
                    .when(sel, |s| s.bg(rgb(t.bg_hover)))
                    .child(SharedString::from(title))
                    .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                        let _ = weak.update(cx, |c, cx| {
                            if let Some(lix) = c.plugin_ix_by_pkg(&pkg) {
                                c.toggle_bottom_dock(lix, cx);
                            }
                        });
                    }),
            );
        }
        // 收起钮（chevron-down；与 resizer 平级，ml_auto 推到行尾）
        let weak_c = weak.clone();
        let collapse_btn = div()
            .id("pf-bottom-collapse")
            .ml_auto()
            .p(px(4.))
            .rounded(px(crate::ui::tokens::radius::CTRL))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(t.bg_hover)))
            .child(crate::ui::icon("chevron-down", 14., t.text_muted))
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                let _ = weak_c.update(cx, |c, cx| {
                    c.layout.pf_bottom_open = false;
                    c.persist_ui();
                    cx.notify();
                });
            });

        // 内容：激活插件的面板（同一解释器；panel_w = 内容区实际宽度）
        let weak2 = weak.clone();
        let body: gpui::AnyElement =
            match active_pkg.as_deref().and_then(|p| self.plugin_ix_by_pkg(p)) {
                Some(ix) => crate::pf_plugin::plugin_panel_view(
                    self,
                    ix,
                    &weak,
                    f32::from(window.viewport_size().width - self.layout.slp_w.into()),
                ),
                None => div().flex_1().into_any_element(),
            };

        // 顶部拖拽把手：上下拖 → 调整高度（body_shell 根 mouse move/up 跟踪）
        Some(
            div()
                .id("pf-bottom-dock")
                .flex()
                .flex_col()
                .h(px(self.layout.pf_bottom_h))
                .min_h_0()
                .border_t_1()
                .border_color(rgb(t.border))
                .bg(rgb(t.bg))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(30.))
                        .flex_none()
                        .child(header)
                        // 把手占 header 右侧余量：透明，拖拽热区宽 8px 上下满高
                        .child(
                            div()
                                .id("pf-bottom-resizer")
                                .flex_1()
                                .h_full()
                                .cursor_row_resize()
                                .on_mouse_down(gpui::MouseButton::Left, {
                                    let weak = weak2.clone();
                                    move |ev, window, cx| {
                                        let y = window.mouse_position().y;
                                        let _ = weak.update(cx, |c, cx| {
                                            c.layout.pf_bottom_drag =
                                                Some((f32::from(y), c.layout.pf_bottom_h));
                                        });
                                        let _ = ev;
                                    }
                                }),
                        )
                        .child(collapse_btn),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(body),
                )
                .into_any_element(),
        )
    }
}
