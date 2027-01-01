//! Guide to the user's own API key: how to create one, and the field for it.

use super::dialog::{self, Dialog};
use crate::shell_vm::ShellVm;
use crate::vm::{ApiKeyVm, KeyFormVm, KeyWaitVm, DASHBOARD};
use duckify_components::{Icon, IconName, PillButton, PillStyle, Spinner, TextField};
use duckify_i18n::t as t_;
use duckify_theme::Theme;
use gpui::{
    div, prelude::*, px, AnyElement, App, Context, Div, Entity, FontWeight, Pixels, Window,
};

/// Height of the box with the address, the same as of the field below it.
const BOX: Pixels = px(36.);

/// What the guide needs besides its steps, which scroll in a low window.
const AROUND: Pixels = px(330.);

/// `closing`: how far the fade-out is (0..1), `None` while the dialog is open. `height` is
/// that of the window.
#[allow(clippy::too_many_arguments)]
pub fn render(
    vm: &ApiKeyVm,
    field: Option<&Entity<TextField>>,
    copied: bool,
    closing: Option<f32>,
    height: Pixels,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    match vm {
        ApiKeyVm::Form(form) => self::form(form, field, copied, closing, height, shell, t, cx),
        ApiKeyVm::Waiting(wait) => waiting(wait, copied, closing, shell, t, cx),
    }
}

fn button(
    id: &'static str,
    label: String,
    shell: &Entity<ShellVm>,
    f: impl Fn(&mut ShellVm, &mut Context<ShellVm>) + 'static,
) -> PillButton {
    let shell = shell.clone();
    PillButton::new(id, label)
        .compact()
        .on_click(move |_: &mut Window, cx: &mut App| shell.update(cx, |s, cx| f(s, cx)))
}

fn copy_label(copied: bool, label: &str) -> String {
    t_(if copied { "auth.link_copied" } else { label })
}

#[allow(clippy::too_many_arguments)]
fn form(
    vm: &KeyFormVm,
    field: Option<&Entity<TextField>>,
    copied: bool,
    closing: Option<f32>,
    height: Pixels,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let (c, m) = (t.colors, &t.metrics);
    let title = t_("api_key.title");
    let text = |s: String| {
        div()
            .text_size(m.text_small + px(1.))
            .text_color(c.text_muted)
            .whitespace_normal()
            .child(s)
    };
    let line = || div().flex().items_center().gap(m.space_3);
    let uri = vm.redirect_uri.clone();
    let address = line()
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(Pixels::ZERO)
                .items_center()
                .h(BOX)
                .px(m.space_4)
                .rounded(m.control_radius(BOX))
                .bg(c.fill)
                .text_size(m.text_small + px(1.))
                .child(uri.clone()),
        )
        .child(button(
            "api-key-copy",
            copy_label(copied, "api_key.copy"),
            shell,
            move |s, cx| s.copy_text(uri.clone(), cx),
        ));
    let paste = line()
        .children(field.map(|f| div().flex_1().min_w(Pixels::ZERO).child(f.clone())))
        .child(button(
            "api-key-paste",
            t_("api_key.paste"),
            shell,
            |s, cx| s.paste_api_key(cx),
        ));
    let dashboard = PillButton::new("api-key-dashboard", t_("api_key.open_dashboard"))
        .compact()
        .on_click(|_, cx| cx.open_url(DASHBOARD));
    let steps = [
        step(t_("api_key.step_open"), t).child(div().flex().child(dashboard)),
        step(t_("api_key.step_create"), t).child(address),
        step(t_("api_key.step_save"), t),
        step(t_("api_key.step_paste"), t).child(paste),
    ];
    let steps = steps.into_iter().enumerate().map(|(i, body)| {
        div()
            .flex()
            .items_start()
            .gap(m.space_4)
            .child(number(i + 1, t))
            .child(body)
    });
    let content = [
        dialog::title(title.clone().into(), t),
        text(vm.intro.clone()),
        div().child(
            div()
                .id("api-key-steps")
                .max_h(height - AROUND)
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(m.space_6)
                        .py(m.space_3)
                        .children(steps),
                ),
        ),
    ];
    let problem = vm.problem.as_ref().map(|p| {
        div()
            .flex()
            .items_start()
            .gap(m.space_3)
            .text_size(m.text_small + px(1.))
            .child(
                div()
                    .flex_none()
                    .pt(px(2.))
                    .child(Icon::new(IconName::Warning).size(m.icon_sm).color(c.danger)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .whitespace_normal()
                    .child(p.clone()),
            )
    });
    let buttons = div()
        .flex()
        .justify_end()
        .gap(m.space_3)
        .pt(m.space_3)
        .child(button("api-key-later", vm.close.clone(), shell, |s, cx| {
            s.close_api_key(cx)
        }))
        .child(
            button("api-key-connect", t_("api_key.connect"), shell, |s, cx| {
                s.submit_api_key(cx)
            })
            .style(PillStyle::Primary),
        );
    let content = content.into_iter().chain(problem).chain([buttons]);
    dialog::card(&title, px(520.), content, closing, t, cx)
}

fn step(text: String, t: &Theme) -> Div {
    let m = &t.metrics;
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(Pixels::ZERO)
        .gap(m.space_3)
        .child(
            div()
                .text_size(m.text_small + px(1.))
                .whitespace_normal()
                .child(text),
        )
}

fn number(n: usize, t: &Theme) -> Div {
    let (c, m) = (t.colors, &t.metrics);
    let size = px(20.);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(size)
        .rounded(size / 2.)
        .bg(c.accent)
        .text_color(c.on_accent)
        .text_size(m.text_xs)
        .font_weight(FontWeight::SEMIBOLD)
        .child(n.to_string())
}

fn waiting(
    vm: &KeyWaitVm,
    copied: bool,
    closing: Option<f32>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let m = &t.metrics;
    let sign = if vm.trouble {
        Icon::new(IconName::Warning)
            .size(m.icon_md)
            .color(t.colors.danger)
            .into_any_element()
    } else {
        Spinner::new("api-key-waiting")
            .size(m.icon_md)
            .into_any_element()
    };
    let mut buttons = vec![button(
        "api-key-back",
        t_("api_key.back"),
        shell,
        |s, cx| s.close_api_key(cx),
    )];
    if let Some(url) = vm.url.clone() {
        let copy = copy_label(copied, "auth.copy_link");
        buttons.push(button("api-key-link", copy, shell, move |s, cx| {
            s.copy_text(url.clone(), cx)
        }));
        let again = t_(if vm.trouble {
            "auth.retry"
        } else {
            "auth.open_again"
        });
        buttons.push(
            button("api-key-again", again, shell, |s, _| {
                s.app().reopen_browser()
            })
            .style(PillStyle::Primary),
        );
    }
    let dialog = Dialog {
        sign: Some(sign),
        title: vm.title.clone(),
        text: vm.text.clone(),
        buttons,
    };
    dialog::render(dialog, closing, t, cx)
}

/// Above the pages while there is no key: they have little to show without one.
pub fn banner(shell: &Entity<ShellVm>, t: &Theme) -> Div {
    let (c, m) = (t.colors, &t.metrics);
    // The page below adds `page_top` of its own.
    let (top, bottom) = (m.page_top(), m.gap - m.page_top());
    div().px(m.gap).pt(top).pb(bottom).child(
        div()
            .flex()
            .items_center()
            .gap(m.space_4)
            .pl(m.space_6)
            .pr(m.space_3)
            .py(m.space_3)
            .rounded(m.radius_lg)
            .bg(c.card)
            .border(t.panel_border())
            .border_color(c.card_border)
            .text_size(m.text_small + px(1.))
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .whitespace_normal()
                    .child(t_("api_key.banner")),
            )
            .child(
                button("api-key-add", t_("api_key.add"), shell, |s, cx| {
                    s.open_api_key(cx)
                })
                .style(PillStyle::Primary),
            ),
    )
}
