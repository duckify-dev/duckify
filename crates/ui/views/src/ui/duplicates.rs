//! The dialog with the duplicates of a playlist, and the question before songs that are
//! in it already are added again.

use super::dialog::{self, Dialog};
use crate::shell_vm::ShellVm;
use crate::vm::{track_cover, AddAgainVm, DuplicateRow, DuplicatesVm, Fate, COVER_SMALL};
use duckify_components::{Cover, Icon, IconName, PillButton, PillStyle, Spinner};
use duckify_i18n::t as t_;
use duckify_theme::Theme;
use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, App, Div, Entity, FontWeight, Pixels,
    SharedString, Stateful,
};

const WIDTH: Pixels = px(620.);
const FATE_WIDTH: Pixels = px(130.);
const CHECK: Pixels = px(20.);
/// The rest of the dialog, and free room around it.
const AROUND: Pixels = px(280.);
/// So many rows fit before the list scrolls, if the window is high enough.
const ROWS: usize = 8;

/// `closing`: how far the fade-out is (0..1), `None` while the dialog is open.
pub fn render(
    vm: &DuplicatesVm,
    closing: Option<f32>,
    height: Pixels,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let (c, m) = (t.colors, &t.metrics);
    let title: SharedString = t_("duplicates.title").into();
    let sign = vm
        .waiting
        .then(|| Spinner::new("duplicates-waiting").size(m.icon_md));
    let head = div()
        .flex()
        .items_center()
        .gap(m.space_4)
        .children(sign)
        .child(dialog::title(title.clone(), t).flex_1().min_w(Pixels::ZERO));
    let text = div()
        .text_size(m.text_small + px(1.))
        .text_color(c.text_muted)
        .whitespace_normal()
        .child(vm.text.clone());
    let (s_close, s_remove) = (shell.clone(), shell.clone());
    let close = t_(if vm.rows.is_empty() {
        "duplicates.close"
    } else {
        "menu.cancel"
    });
    let buttons = div()
        .flex()
        .justify_end()
        .gap(m.space_3)
        .pt(m.space_3)
        .child(
            PillButton::new("duplicates-close", close)
                .compact()
                .on_click(move |_, cx| s_close.update(cx, |s, cx| s.close_duplicates(cx))),
        )
        .children(vm.remove.clone().map(|label| {
            PillButton::new("duplicates-remove", label)
                .compact()
                .style(PillStyle::Primary)
                .on_click(move |_, cx| s_remove.update(cx, |s, cx| s.remove_duplicates(cx)))
        }));
    let mut content = vec![head, text];
    if !vm.rows.is_empty() {
        let (rows, shell, theme) = (vm.rows.clone(), shell.clone(), t.clone());
        let room = m.row_height * rows.len().min(ROWS) as f32;
        let list = uniform_list("duplicates", rows.len(), move |range, _, _| {
            range.map(|i| row(&rows[i], i, &shell, &theme)).collect()
        });
        content.push(div().child(list.h(room.min(height - AROUND).max(m.row_height)).w_full()));
    }
    content.push(buttons);
    dialog::card(&title, WIDTH, content, closing, t, cx)
}

fn row(r: &DuplicateRow, i: usize, shell: &Entity<ShellVm>, t: &Theme) -> Stateful<Div> {
    let (c, m) = (t.colors, &t.metrics);
    let goes = r.fate == Fate::Goes;
    let (shell, place) = (shell.clone(), r.place);
    let check = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(CHECK)
        .rounded(px(5.))
        .border_1()
        .border_color(if goes { c.accent } else { c.text_muted })
        .when(goes, |d| {
            d.bg(c.accent).child(
                Icon::new(IconName::Check)
                    .size(m.icon_sm)
                    .color(c.on_accent),
            )
        });
    let seed = crate::vm::cover_seed(&r.track);
    let line = |text: String| div().truncate().child(text);
    let small = |d: Div| d.text_size(m.text_small).text_color(c.text_muted);
    let number = duckify_i18n::tf("duplicates.place", &[("n", &(place + 1))]);
    let album = r.track.album.as_ref().map(|a| a.name.clone());
    div()
        .id(("duplicate", i))
        .w_full()
        .h(m.row_height)
        .flex()
        .items_center()
        .gap(m.space_4)
        .px(m.space_3)
        // A line between songs, none between copies of one.
        .border_t_1()
        .border_color(if r.first && i > 0 {
            c.separator
        } else {
            gpui::transparent_black()
        })
        .cursor_pointer()
        .hover(|s| s.bg(c.hover))
        .on_click(move |_, _, cx| shell.update(cx, |s, cx| s.toggle_duplicate(place, cx)))
        .child(check)
        .child(Cover::new(seed, m.row_cover).url(track_cover(&r.track, COVER_SMALL)))
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(
                    line(r.track.name.clone())
                        .text_size(m.text_base)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text),
                )
                .child(small(line(r.track.artist_names()))),
        )
        .child(
            small(div())
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(line(album.unwrap_or_default()))
                .child(line(number)),
        )
        .child(
            div()
                .flex_none()
                .w(FATE_WIDTH)
                .text_size(m.text_small)
                .text_right()
                .text_color(if goes { c.danger } else { c.text_muted })
                .child(r.fate.label()),
        )
}

pub fn question(
    vm: &AddAgainVm,
    closing: Option<f32>,
    shell: &Entity<ShellVm>,
    t: &Theme,
    cx: &App,
) -> AnyElement {
    let last = vm.buttons.len() - 1;
    let buttons = vm.buttons.iter().enumerate().map(|(i, (label, answer))| {
        let (shell, answer) = (shell.clone(), *answer);
        PillButton::new(("add-again", i), label.clone())
            .compact()
            .style(if i == last {
                PillStyle::Primary
            } else {
                PillStyle::Secondary
            })
            .on_click(move |_, cx| shell.read(cx).app().answer_add(answer))
    });
    let dialog = Dialog {
        sign: None,
        title: vm.title.clone(),
        text: vm.text.clone(),
        buttons: buttons.collect(),
    };
    dialog::render(dialog, closing, t, cx)
}
