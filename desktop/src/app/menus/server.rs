//! The SSH route and the lifetime of a session are independent choices.
use super::*;
use crate::transport::ServiceState;

const MUTED: u32 = 0xb3b6b1;
const BLUE: u32 = 0x91ccf2;
const GREEN: u32 = 0xaed987;
const WARN: u32 = 0xf2b483;

fn line() -> Div {
    div().flex_shrink_0().h(px(1.)).bg(rgb(0x484947))
}
fn row(height: f32) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(height))
        .gap(px(9.))
}
fn heading(text: &'static str) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(15.))
        .child(text)
}
fn label(text: &'static str) -> Div {
    div().w(px(68.)).flex_shrink_0().child(text)
}
fn action(id: &'static str, op: Op, cx: &Context<Desktop>) -> Stateful<Div> {
    let hover = match op {
        Op::Save(true) => 0xbfe59f,
        Op::Save(false) => 0x595b58,
        _ => 0x40423f,
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .rounded(px(6.))
        .hover(move |s| s.bg(rgb(hover)))
        .on_click(cx.listener(move |s, _, w, cx| s.perform(op.clone(), w, cx)))
}
fn route_node(symbol: &'static str, name: &str, color: u32) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.))
        .child(icon(symbol, 30., color))
        .child(
            div()
                .w_full()
                .text_center()
                .truncate()
                .text_size(px(13.))
                .child(name.to_owned()),
        )
}
fn route(gateway: Option<&Profile>, target: &str) -> Div {
    let arrow = || icon("route", 21., MUTED).mb(px(22.));
    row(65.)
        .child(route_node("laptop", "本机", 0xe4e5e2))
        .when_some(gateway, |d, via| {
            d.child(arrow())
                .child(route_node("server", &via.name, BLUE))
        })
        .child(arrow())
        .child(route_node("terminal", target, 0xe4e5e2))
}

fn shared_connections<'a>(
    settings: &'a Settings,
    owner: &'a Profile,
) -> impl Iterator<Item = &'a Profile> {
    settings.servers.iter().filter(move |p| {
        let address = &settings.via(p).unwrap_or(p).address;
        let host = &owner.address;
        p.persistent
            && address.host == host.host
            && address.user == host.user
            && address.port == host.port
    })
}

impl Editor {
    fn info(&self) -> Option<&transport::ServiceInfo> {
        self.service.as_ref()?.as_ref().ok()
    }

    pub(super) fn install_label(&self) -> &'static str {
        match self.info().map(|info| &info.state) {
            Some(ServiceState::Running { .. }) => "升级服务",
            Some(ServiceState::Missing) => "安装服务",
            _ => "安装或升级服务",
        }
    }

    fn retention_hint(&self, saved: bool) -> &'static str {
        if !self.profile.persistent {
            return "使用普通 SSH 连接";
        }
        if saved {
            match self.info().map(|i| &i.state) {
                Some(ServiceState::Missing | ServiceState::Unavailable) => {
                    return "服务就绪前使用普通 SSH，断开后无法恢复";
                }
                Some(ServiceState::Running { legacy: true, .. }) => {
                    return "旧版服务可能不支持跨设备加入";
                }
                Some(ServiceState::Running { .. }) => return "可重新连接，也可从其他设备加入",
                None => {}
            }
        }
        "服务就绪后，可重新连接或从其他设备加入"
    }

    fn status(&self, compact: bool) -> Div {
        let (title, color) = match &self.service {
            _ if self.checking.is_some() => ("正在检查…", BLUE),
            None => ("未检查", MUTED),
            Some(Err(_)) => ("检查失败", WARN),
            Some(Ok(info)) => match info.state {
                ServiceState::Missing => ("未安装服务", WARN),
                ServiceState::Unavailable => ("服务不可用", WARN),
                ServiceState::Running { legacy: true, .. } => ("运行中 · 旧版服务", WARN),
                ServiceState::Running { .. } if compact => ("服务已就绪", GREEN),
                ServiceState::Running { .. } => ("运行中", GREEN),
            },
        };
        div()
            .flex()
            .items_center()
            .gap(px(7.))
            .child(div().rounded_full().size(px(9.)).bg(rgb(color)))
            .child(
                div()
                    .when(!compact, |d| d.text_color(rgb(color)))
                    .child(title),
            )
    }

    pub(super) fn host_form(&self, settings: &Settings, cx: &Context<Desktop>) -> Div {
        let p = &self.profile;
        let via = settings.via(p);
        let name = self.fields[0].read(cx).value();
        let address = self.fields[1].read(cx).value();
        let target = [name.trim(), address.trim()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("目标机");
        let owner = via.map_or(target, |g| g.name.as_str());
        let saved = self.saved_route(settings, cx);
        let password = self.fields[5].read(cx);
        let stored = !p.address.credential.is_empty() && password.is_empty();
        let warn = p.persistent && via.is_some() && (!password.is_empty() || stored && !self.clear);
        let mut form = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .px(px(9.))
            .child(line().mt(px(2.)).mb(px(7.)));
        for (i, field) in self.fields.iter().enumerate() {
            let button = match i {
                4 => Some(("folder", Op::ChooseKey)),
                5 => Some((
                    if password.masked() { "eye" } else { "eye-off" },
                    Op::Reveal,
                )),
                _ => None,
            };
            form = form.child(
                row(34.)
                    .child(label(["名称", "地址", "用户名", "端口", "私钥", "密码"][i]))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .relative()
                            .h(px(30.))
                            .child(field.clone())
                            .when_some(button, |d, (symbol, op)| {
                                d.child(
                                    action(symbol, op, cx)
                                        .absolute()
                                        .top(px(2.))
                                        .right(px(3.))
                                        .size(px(26.))
                                        .child(icon(symbol, 16., MUTED)),
                                )
                            }),
                    )
                    .when(i == 5 && stored, |d| {
                        d.child(
                            action("clear-password", Op::Clear, cx)
                                .h(px(27.))
                                .gap(px(6.))
                                .text_size(px(12.))
                                .child("保存时清除")
                                .child(controls::toggle(self.clear)),
                        )
                    }),
            );
        }
        form = form
            .child(line().my(px(7.)))
            .child(heading("连接方式"))
            .child(
                row(39.).child(label("跳板机")).child(
                    action("choose-gateway", Op::Jump, cx)
                        .flex_1()
                        .min_w_0()
                        .h(px(30.))
                        .px(px(9.))
                        .border_1()
                        .border_color(rgb(0x50524e))
                        .bg(rgb(0x222323))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .child(via.map_or("直连", |g| &g.name).to_owned()),
                        )
                        .child(icon("down", 15., MUTED)),
                ),
            )
            .child(route(via, target))
            .child(line().mt(px(2.)))
            .child(
                action("retain-session", Op::Persist, cx)
                    .py(px(7.))
                    .gap(px(5.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(heading("断开后保留会话"))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(if warn { WARN } else { MUTED }))
                                    .child(if warn {
                                        format!("新建会话时，跳板机 {owner} 可读取目标密码")
                                    } else {
                                        self.retention_hint(saved).to_owned()
                                    }),
                            ),
                    )
                    .child(controls::toggle(p.persistent)),
            );
        if p.persistent {
            let status = if saved {
                action("manage-service", Op::Go(Layer::Service), cx)
                    .h(px(34.))
                    .gap(px(5.))
                    .child(self.status(true))
                    .child(div().flex_1())
                    .child(div().text_color(rgb(BLUE)).child("管理"))
                    .child(icon("right", 14., MUTED))
                    .into_any_element()
            } else {
                row(34.)
                    .text_color(rgb(MUTED))
                    .text_size(px(13.))
                    .child("保存连接设置后即可管理会话服务")
                    .into_any_element()
            };
            form = form.child(
                div()
                    .border_1()
                    .rounded(px(7.))
                    .border_color(rgb(0x535550))
                    .px(px(10.))
                    .child(
                        row(33.).child("托管主机").child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_right()
                                .child(owner.to_owned()),
                        ),
                    )
                    .child(line())
                    .child(status),
            );
        }
        form
    }

    pub(super) fn host_buttons(&self, settings: &Settings, cx: &Context<Desktop>) -> Div {
        let p = &self.profile;
        div()
            .px(px(9.))
            .pb(px(5.))
            .flex_shrink_0()
            .child(line().my(px(8.)))
            .child(
                row(33.)
                    .when(settings.profile(&p.id).is_some(), |d| {
                        d.child(
                            action("duplicate-host", Op::Duplicate, cx)
                                .h_full()
                                .gap(px(4.))
                                .text_size(px(13.))
                                .child(icon("copy", 14., MUTED))
                                .child("复制"),
                        )
                        .child(
                            action("delete-host", Op::Go(Layer::Delete(p.id.clone())), cx)
                                .h_full()
                                .px(px(4.))
                                .text_color(rgb(0xefa292))
                                .text_size(px(13.))
                                .child("删除"),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        action("save-host", Op::Save(false), cx)
                            .h_full()
                            .px(px(19.))
                            .bg(rgb(0x494b48))
                            .child("保存"),
                    )
                    .child(
                        action("save-connect", Op::Save(true), cx)
                            .h_full()
                            .px(px(14.))
                            .bg(rgb(GREEN))
                            .text_color(rgb(0x162411))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("保存并连接"),
                    ),
            )
    }

    pub(super) fn service_details(&self, settings: &Settings) -> Div {
        let owner = settings.via(&self.profile).unwrap_or(&self.profile);
        let info = self.info();
        let user = info.map(|i| &i.user).unwrap_or(&owner.address.user);
        let version = match info.map(|i| &i.state) {
            Some(ServiceState::Running {
                installed_version, ..
            }) => installed_version.as_deref().unwrap_or("未知"),
            _ => "—",
        };
        let pair = |key: &'static str, value: &str| {
            row(30.).child(key).child(
                div()
                    .flex_1()
                    .text_right()
                    .truncate()
                    .child(value.to_owned()),
            )
        };
        let mut body = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .px(px(10.))
            .child(line().mt(px(2.)).mb(px(7.)))
            .child(
                row(30.)
                    .child("状态")
                    .child(div().flex_1())
                    .child(self.status(false)),
            )
            .child(pair("托管主机", &owner.name))
            .child(pair(
                "登录账号",
                if user.is_empty() {
                    "由 SSH 配置决定"
                } else {
                    user
                },
            ))
            .child(pair("已安装版本", version));
        if let Some(Err(err)) = &self.service
            && self.checking.is_none()
        {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(WARN))
                    .child(format!("{err:#}")),
            );
        }
        body = body
            .child(line().my(px(7.)))
            .child(heading("共用此服务的连接").mb(px(8.)));
        let mut connections = shared_connections(settings, owner).peekable();
        if connections.peek().is_none() {
            body = body.child(
                row(35.)
                    .text_color(rgb(MUTED))
                    .child("暂无已启用会话保留的连接"),
            );
        }
        for p in connections {
            let detail = settings
                .via(p)
                .map_or_else(|| "直连".to_owned(), |via| format!("经 {}", via.name));
            body = body.child(line()).child(
                row(37.)
                    .child(icon("server", 18., 0xdadcda))
                    .child(div().min_w_0().flex_1().truncate().child(p.name.clone()))
                    .child(
                        div()
                            .max_w(px(170.))
                            .truncate()
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child(detail),
                    ),
            );
        }
        body
    }

    pub(super) fn confirmation(&self, settings: &Settings) -> String {
        let owner = settings.via(&self.profile).unwrap_or(&self.profile);
        let user = self.info().map(|i| &i.user).unwrap_or(&owner.address.user);
        let account = if user.is_empty() {
            "SSH 默认账号".to_owned()
        } else {
            user.clone()
        };
        let host = &owner.address;
        let endpoint = if host.port == 0 {
            host.host.clone()
        } else {
            format!("{}:{}", host.host, host.port)
        };
        format!(
            "托管主机  {}（{}）\n登录账号  {}\n将在 ~/.local/bin 安装或升级 pico-server，使用 systemd 用户服务运行。随后为 {} 开启会话保留并连接。",
            owner.name, endpoint, account, self.profile.name
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Settings, shared_connections};

    #[test]
    fn service_is_shared_by_retained_connections_on_the_same_first_hop_account() {
        let mut settings = Settings::default();
        settings.servers = serde_json::from_str(
            r#"[
            {"id":"g","name":"gateway","host":"gw","user":"alice"},
            {"id":"d","name":"dev","host":"box","user":"bob","jump":"g"},
            {"id":"t","name":"test","host":"box2","jump":"g","persistent":false},
            {"id":"a","name":"alternate key","host":"gw","user":"alice","identity":"key"},
            {"id":"b","name":"other account","host":"gw","user":"bob"},
            {"id":"p","name":"other port","host":"gw","user":"alice","port":2222},
            {"id":"x","name":"unrelated","host":"other","user":"alice"}
        ]"#,
        )
        .unwrap();
        let owner = settings.via(&settings.servers[1]).unwrap();
        let names: Vec<_> = shared_connections(&settings, owner)
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["gateway", "dev", "alternate key"]);
    }
}
