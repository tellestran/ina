//! Ina's design language: the sizes there are, and the controls made of them.
//!
//! Everything here is made afresh for each view, so it is plain elements and no state.

use rune::{Chord, Color, El, Icon, KeyPlatform, ScrollSpec, Span, TextEdit, Tx, col, el, icon, rich, row, text, text_input};
use rune_kit::ScrollBar;

use crate::app::App;
use crate::theme::Theme;

// Space.
pub const XS: f32 = 2.0;
pub const S: f32 = 4.0;
pub const M: f32 = 8.0;
pub const L: f32 = 12.0;
pub const XL: f32 = 16.0;

// Heights.
/// A button, or a choice in a group.
pub const CONTROL: f32 = 24.0;
/// A row of a list in the sidebar, a field, and the group around choices.
pub const ROW: f32 = 28.0;
/// A row of a list that has the window's attention.
pub const ROW_LARGE: f32 = 32.0;
/// A bar over a pane.
pub const BAR: f32 = 36.0;
/// The window's top, which the traffic lights are in.
pub const TITLE: f32 = 38.0;

// Corners: what is inside something rounded is rounded less.
pub const INNER: f32 = 4.0;
pub const ROUND: f32 = 6.0;
pub const CARD: f32 = 10.0;

/// How far each folder down a tree sits in from the one above it.
pub const INDENT: f32 = 14.0;
pub const ICON: f32 = 16.0;
pub const ICON_SMALL: f32 = 14.0;
/// How wide a page of text or options gets.
pub const PAGE: f32 = 780.0;

/// What is pressed: an icon.
pub fn icon_button(th: &Theme, key: String, i: &'static Icon, what: &str, f: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    row().key(key).role("button").label(what).help(what).size(CONTROL, CONTROL).radius(ROUND).center().hover_fill(th.hover)
        .on_press(move |a: &mut App, tx: &mut Tx| { tx.instant(); f(a, tx) })
        .child(icon(i, ICON).color(th.kit.c.text_muted))
}

/// What is pressed: a word. `on` is for one that is a choice, or that waits to be pressed again.
pub fn button(th: &Theme, key: String, label: &str, on: bool, f: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let e = row().key(key).role("button").label(label).h(CONTROL).px(M).radius(ROUND).center().hover_fill(if on { th.sidebar_selected } else { th.hover })
        .on_press(move |a: &mut App, tx: &mut Tx| { tx.instant(); f(a, tx) })
        .child(text(label).font(th.kit.ty.ui_medium).color(if on { th.fg } else { th.kit.c.text_muted }).nowrap());
    if on { e.fill(th.sidebar_selected) } else { e }
}

/// A button that is the thing to do where it is.
pub fn action(th: &Theme, key: &'static str, label: &'static str, f: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    row().key(key).role("button").label(label).h(ROW).px(M).min_w(0.0).radius(ROUND).center().border(1.0, edge(th)).fill(th.fg.alpha(0.03)).hover_fill(th.hover)
        .on_press(move |a: &mut App, tx: &mut Tx| { tx.instant(); f(a, tx) })
        .child(text(label).font(th.kit.ty.ui_medium).color(th.fg).min_w(0.0).truncate())
}

pub type Press = Box<dyn Fn(&mut App, &mut Tx)>;

/// Choices beside each other, one of them on.
pub fn segments(th: &Theme, items: Vec<(&'static str, String, bool, Press)>) -> El {
    counted_segments(th, items.into_iter().map(|(key, label, on, f)| (key, label, None, on, f)).collect())
}

/// Keep each count on the label's baseline and center the whole phrase as one run.
pub fn counted_segments(th: &Theme, items: Vec<(&'static str, String, Option<usize>, bool, Press)>) -> El {
    row().h(ROW).px(XS).center_y().gap(XS).radius(ROUND).fill(th.fg.alpha(0.05)).children(items.into_iter().map(|(key, label, n, on, f)| {
        let (name, caption) = if let Some(n) = n {
            let name = format!("{label} {n}");
            let count = Span::new(label.len() + 1, name.len()).color(th.kit.c.text_faint).weight(400.0);
            (name.clone(), rich(name, vec![count]))
        } else {
            (label.clone(), text(label))
        };
        let e = row().key(key).role("tab").label(name).focus_selected(on).h(CONTROL).px(M).radius(INNER).center().grow(1.0)
            .hover_fill(if on { th.sidebar_selected } else { th.hover })
            .on_press(move |a: &mut App, tx: &mut Tx| { tx.instant(); f(a, tx) })
            .child(caption.font(th.kit.ty.ui_medium).color(if on { th.fg } else { th.kit.c.text_muted }).nowrap());
        if on { e.fill(th.sidebar_selected) } else { e }
    }))
}

/// A row of a list, to be given what it does.
pub fn item(th: &Theme, on: bool, height: f32) -> El {
    let e = row().w_full().h(height).px(M).gap(M).radius(ROUND).center_y().hover_fill(if on { th.sidebar_selected } else { th.hover });
    if on { e.fill(th.sidebar_selected) } else { e }
}

/// What stands in front of a row's name, all as wide as a file's icon.
pub fn lead(e: El) -> El {
    row().w(ICON).center().child(e)
}

pub fn dot(c: Color) -> El {
    el().size(6.0, 6.0).radius(3.0).fill(c)
}

pub fn pill(th: &Theme, label: String, c: Color) -> El {
    row().h(XL).min_w(XL).px(5.0).radius(8.0).center().fill(c.alpha(0.16)).child(text(label).font(th.kit.ty.small_medium).color(c).nowrap())
}

/// The name of what is under it.
pub fn heading(th: &Theme, label: impl Into<String>) -> El {
    text(label.into()).font(th.kit.ty.small_medium).color(th.kit.c.text_faint).nowrap()
}

/// What is said beside or under something.
pub fn note(th: &Theme, said: impl Into<String>) -> El {
    text(said.into()).font(th.kit.ty.small).color(th.kit.c.text_faint)
}

/// A bar over a pane.
pub fn bar(th: &Theme) -> El {
    row().w_full().min_h(BAR).px(M).gap(M).center_y().fill(th.bg).border_sides([0.0, 0.0, 1.0, 0.0], th.border)
}

/// The edge of what can be typed in or pressed: seen on any of the theme's backgrounds.
pub fn edge(th: &Theme) -> Color {
    th.border.mix(th.fg, 0.04)
}

/// The box around something typed in.
pub fn frame(th: &Theme, focused: bool, wrong: bool) -> El {
    row().h(ROW).radius(ROUND).center_y().fill(th.fg.alpha(0.04))
        .border(1.0, if wrong { th.warning } else if focused { th.accent } else { edge(th) })
}

/// What is typed, to go in a `frame`.
pub fn typed(th: &Theme, key: &'static str, edit: &TextEdit, hint: &str) -> El {
    text_input(edit, th.kit.ty.ui_compact).key(key).label(hint.to_owned()).single_line().w_full().color(th.fg).caret(th.fg, th.selection).placeholder(hint, th.kit.c.text_faint)
}

fn cap(th: &Theme, label: String) -> El {
    row().h(20.0).min_w(20.0).px(5.0).radius(INNER).center().fill(th.fg.alpha(0.05)).border(1.0, edge(th))
        .child(text(label).font(th.kit.ty.small_medium).color(th.kit.c.text_muted).nowrap())
}

/// A shortcut as keys. Not for long lists, where it would be most of what is laid out.
pub fn keycaps(th: &Theme, chord: Option<Chord>) -> El {
    row().gap(XS).children(chord.into_iter().flat_map(|c| c.keycaps_on(KeyPlatform::current())).map(|c| cap(th, c.to_string())))
}

/// A key, and what it does here.
pub fn key_hint(th: &Theme, key: &str, what: &str) -> El {
    row().gap(S + XS).center_y().child(cap(th, key.to_owned())).child(note(th, what).nowrap())
}

/// What floats over the rest.
pub fn card(th: &Theme) -> El {
    let k = &th.kit;
    // A little off the pane's colour in the dark, where a shadow hardly shows.
    col().fill(if k.dark { th.bg.mix(th.fg, 0.012) } else { th.bg }).border(1.0, edge(th)).radius(CARD).clip_rounded(CARD)
        .shadow(12.0, 32.0, Color::BLACK.alpha(if k.dark { 0.40 } else { 0.14 }))
}

/// A pane with nothing in it, and what can be done about that.
pub fn empty(th: &Theme, said: &str, more: Option<El>) -> El {
    col().w_full().h_full().center().gap(L).px(XL).fill(th.bg)
        .child(text(said).font(th.kit.ty.ui_compact).color(th.kit.c.text_muted)).children(more)
}

/// Something taller than its place.
pub fn scrolls(th: &Theme, key: impl Into<String>, inside: El) -> El {
    col().key(key.into()).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(inside).scroll_bar(&th.kit)
}
