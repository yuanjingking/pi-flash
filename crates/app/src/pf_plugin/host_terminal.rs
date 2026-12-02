//! PF 插件宿主——终端面板（契约 v7，90-11）：插件名下终端的建/关/清场与
//! 退出回推。终端本体（PTY / alacritty / 绘制 / 键盘）全复用宿主内置终端，
//! 插件只拿「名下所有权」：这类终端**不进内容区 tab 带**，渲染走组件树
//! `terminal` 节点（panel/parse.rs），键盘派发走 [`Chat::terminal_key_at`]。
//!
//! 回推通道：on-event kind="terminal"，id = 终端名，path = JSON
//! `{"op":"opened"|"failed"|"exit","name":…[,"reason"/"code"]}`。插件主动
//! terminal-close 静默（无回推）；子进程退出 / 裸 `exit` 关闭才回推 exit。
//! JS 载体暂无此面（契约 v7 只开 wasm 通道；JS 需 ctx.terminal* + 胶水，
//! 后续按需补）。

use pf_plugin_host::PluginAction;

use crate::Chat;

impl Chat {
    /// 建插件名下终端（契约 v7 terminal-open 动作消费点）。结果经
    /// on-event kind="terminal" 回推 opened / failed；不进内容区 tab 带、
    /// 不动 active_terminal / content_view。
    pub(crate) fn plugin_terminal_open(
        &mut self,
        ix: usize,
        name: &str,
        cwd: &str,
        cx: &mut gpui::Context<Self>,
    ) {
        let pkg = match self.plugins.plugins.get(ix) {
            Some(e) => e.manifest.id.clone(),
            None => return,
        };
        // 幂等：同名已存在直接回推 opened（插件状态机可能重复申请）
        if self.plugin_term_ix(&pkg, name).is_some() {
            let payload = serde_json::json!({"op": "opened", "name": name}).to_string();
            self.plugin_term_notify(&pkg, name, &payload, cx);
            return;
        }
        let fail = |reason: String| {
            serde_json::json!({"op": "failed", "name": name, "reason": reason}).to_string()
        };
        if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c == '\u{0}') {
            let payload = fail("终端名不能为空或含空白".into());
            self.plugin_term_notify(&pkg, name, &payload, cx);
            return;
        }
        // 上限卡口（047-P2-3 同源）：达 TERM_CAP 拒开
        if self.term_cap_blocked(cx) {
            let payload = fail("终端数已达上限".into());
            self.plugin_term_notify(&pkg, name, &payload, cx);
            return;
        }
        let cwd_path = std::path::PathBuf::from(cwd);
        if !cwd_path.is_dir() {
            let payload = fail(format!("cwd 不是目录：{cwd}"));
            self.plugin_term_notify(&pkg, name, &payload, cx);
            return;
        }
        let Some(tx) = self.ws.term_events.clone() else {
            let payload = fail("终端事件通道未就绪".into());
            self.plugin_term_notify(&pkg, name, &payload, cx);
            return;
        };
        // 字格尺寸：优先用宿主实测缓存；无 window 面（page-active/恢复）
        // 时退估计值，首帧 TextAreaSizeRequest 自校正
        let (cell_w, line_h) = if self.ws.term_cell.0 > 0.0 {
            self.ws.term_cell
        } else {
            let fs = crate::terminal::font_size();
            (fs * 0.6, fs * 1.25)
        };
        let font_size = crate::terminal::font_size();
        self.ws.term_seq += 1;
        let id = self.ws.term_seq;
        let focus = cx.focus_handle();
        let proxy = crate::terminal::Proxy { tab: id, tx };
        match crate::terminal::spawn_terminal(
            id, cwd_path, cell_w, line_h, font_size, focus, proxy, None,
        ) {
            Ok(mut tab) => {
                tab.owner = Some((pkg.clone(), name.to_string()));
                self.ws.terminals.push(tab);
                let payload = serde_json::json!({"op": "opened", "name": name}).to_string();
                self.plugin_term_notify(&pkg, name, &payload, cx);
                cx.notify();
            }
            Err(e) => {
                let payload = fail(format!("terminal spawn failed: {e}"));
                self.plugin_term_notify(&pkg, name, &payload, cx);
            }
        }
    }

    /// 关插件名下终端（契约 v7 terminal-close 动作消费点）：静默关，无回推；
    /// name 不存在 = 忽略。
    pub(crate) fn plugin_terminal_close(
        &mut self,
        ix: usize,
        name: &str,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some(pkg) = self.plugins.plugins.get(ix).map(|e| e.manifest.id.clone()) else {
            return;
        };
        if let Some(tix) = self.plugin_term_ix(&pkg, name) {
            self.term_shutdown_remove(tix, cx);
        }
    }

    /// 插件停用/卸载清场：名下终端全关（无回推；plugin_evict 无 cx 面）。
    pub(crate) fn plugin_terminals_close_all(&mut self, pkg: &str) {
        let tixes: Vec<usize> = self
            .ws
            .terminals
            .iter()
            .enumerate()
            .filter(|(_, t)| t.owner.as_ref().is_some_and(|(p, _)| p == pkg))
            .map(|(i, _)| i)
            .collect();
        for tix in tixes.into_iter().rev() {
            let _ = self.ws.terminals[tix]
                .pty
                .send(alacritty_terminal::event_loop::Msg::Shutdown);
            self.ws.terminals.remove(tix);
            // active_terminal 平移/夹紧（term_shutdown_remove 同款，此处无 cx 不 notify）
            self.ws.active_terminal = match self.ws.active_terminal {
                Some(a) if a == tix => {
                    (!self.ws.terminals.is_empty()).then(|| tix.min(self.ws.terminals.len() - 1))
                }
                Some(a) if a > tix => Some(a - 1),
                other => other,
            };
        }
    }

    /// 插件名下终端在 terminals 的下标（owner = (pkg, name)）。
    fn plugin_term_ix(&self, pkg: &str, name: &str) -> Option<usize> {
        self.ws.terminals.iter().position(|t| {
            t.owner
                .as_ref()
                .map_or(false, |(p, n)| p == pkg && n == name)
        })
    }

    /// PTY 子进程退出（on_term_event ChildExit/Exit）：撤条 + 回推 exit
    /// （插件据事件摘自己的 tab）。code = None 表示无退出码。
    pub(crate) fn plugin_term_exit(
        &mut self,
        pkg: &str,
        name: &str,
        code: Option<i32>,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(tix) = self.plugin_term_ix(pkg, name) {
            self.term_shutdown_remove(tix, cx);
        }
        let payload = serde_json::json!({"op": "exit", "name": name, "code": code}).to_string();
        self.plugin_term_notify(pkg, name, &payload, cx);
    }

    /// 无 window 面（page-active / terminal 回推）的动作消费：Toast 照走，
    /// 终端建/关已去 window 化可直接处理，其余丢弃。
    pub(crate) fn plugin_term_actions(
        &mut self,
        ix: usize,
        actions: Vec<PluginAction>,
        cx: &mut gpui::Context<Self>,
    ) {
        for a in actions {
            match a {
                PluginAction::Toast(m) => self.set_status(m, cx),
                PluginAction::TerminalOpen { name, cwd } => {
                    self.plugin_terminal_open(ix, &name, &cwd, cx)
                }
                PluginAction::TerminalClose { name } => self.plugin_terminal_close(ix, &name, cx),
                other => {
                    eprintln!("[pf-plugin] 无 window 面动作被忽略: {other:?}")
                }
            }
        }
    }

    /// 回推 on-event kind="terminal"（wasm 面；无窗口面：动作经
    /// [`Self::plugin_term_actions`] 消费，处理完照重渲染规则回灌树）。
    fn plugin_term_notify(
        &mut self,
        pkg: &str,
        name: &str,
        payload: &str,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some(ix) = self
            .plugins
            .plugins
            .iter()
            .position(|e| e.manifest.id == pkg)
        else {
            return;
        };
        if !self.plugin_loaded(ix) {
            return;
        }
        if self.plugins.plugins[ix].wasm.is_none() {
            if cfg!(debug_assertions) {
                eprintln!("[pf-plugin] terminal 回推：JS 载体暂无 v7 面（{pkg}）");
            }
            return;
        }
        let (res, actions) = {
            let entry = &mut self.plugins.plugins[ix];
            let Some(inst) = entry.wasm.as_mut() else {
                return;
            };
            (
                inst.on_event("terminal", name, payload),
                inst.pump_actions(),
            )
        };
        match res {
            Ok(()) => {
                self.plugin_term_actions(ix, actions, cx);
                self.plugin_wasm_render(ix, cx);
            }
            Err(e) => self.plugin_broken(ix, format!("{e}"), cx),
        }
    }
}
