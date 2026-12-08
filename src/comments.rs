//! Comments on review lines and their JSON export.

use std::path::{Path, PathBuf};

use rune::{El, FileDialogOptions, Key, TextEdit, Tx, col, row, text, text_input};
use rune_kit::diff::{Annotation, DiffState, LineRange, LineRef, Side};
use serde::Serialize;

use crate::app::{App, EditorTab, Msg};
use crate::review::{Kind, Review};
use crate::theme::Theme;
use crate::ui;

/// The annotation that is the comment being written.
pub const DRAFT: &str = "draft";
pub const INPUT: &str = "comment-input";

/// Lines of one side of a file, and what was said of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub path: String,
    pub side: Side,
    /// 1-based, and in order.
    pub start: u32,
    pub end: u32,
    pub body: String,
    pub excerpt: String,
}

/// A comment being written: a new one, or one being changed.
pub struct Draft {
    pub comment: Comment,
    pub edit: TextEdit,
    pub replaces: Option<usize>,
}

#[derive(Default)]
pub struct Comments {
    pub list: Vec<Comment>,
    pub draft: Option<Draft>,
    /// Changed since the review was last saved.
    pub unsaved: bool,
}

impl Comments {
    /// Shows each under its last line, in the file with its path: the diff's files change as it
    /// is read again.
    pub fn annotate(&self, d: &mut DiffState) {
        let mut out = Vec::new();
        let index = |path: &str| d.files().iter().position(|f| f.path() == path);
        for (i, c) in self.list.iter().enumerate() {
            if self.draft.as_ref().is_some_and(|x| x.replaces == Some(i)) {
                continue;
            }
            if let Some(f) = index(&c.path) {
                out.push(Annotation::new(f, LineRef::new(c.side, c.end), i.to_string()));
            }
        }
        if let Some(x) = &self.draft
            && let Some(f) = index(&x.comment.path)
        {
            out.push(Annotation::new(f, LineRef::new(x.comment.side, x.comment.end), DRAFT));
        }
        d.set_annotations(out);
    }
}

impl Comment {
    pub fn lines(&self) -> String {
        let removed = if self.side == Side::Old { ", removed" } else { "" };
        if self.start == self.end { format!("Line {}{removed}", self.start) } else { format!("Lines {}–{}{removed}", self.start, self.end) }
    }
}

#[derive(Serialize)]
struct ReviewExport<'a> {
    comments: Vec<ExportComment<'a>>,
}

#[derive(Serialize)]
struct ExportComment<'a> {
    path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    side: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_line: Option<u32>,
    line: u32,
    body: &'a str,
}

fn review_json(comments: &[Comment]) -> serde_json::Result<String> {
    let mut list: Vec<_> = comments.iter().collect();
    list.sort_by(|a, b| (&a.path, a.side == Side::New, a.start).cmp(&(&b.path, b.side == Side::New, b.start)));
    let comments = list.into_iter().map(|c| ExportComment {
        path: &c.path,
        side: (c.side == Side::Old).then_some("old"),
        start_line: (c.start != c.end).then_some(c.start),
        line: c.end,
        body: &c.body,
    }).collect();
    let mut out = serde_json::to_string_pretty(&ReviewExport { comments })?;
    out.push('\n');
    Ok(out)
}

fn review_markdown(comments: &[Comment]) -> String {
    let mut ordered: Vec<_> = comments.iter().collect();
    ordered.sort_by_key(|c| (&c.path, c.start, c.side));
    let mut out = String::new();
    let mut previous = None;
    for c in ordered {
        if previous != Some(&c.path) {
            let path = c.path.replace('\n', "\\n").replace('\r', "\\r");
            let ticks = path.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(ticks + 1);
            let pad = if path.starts_with('`') || path.ends_with('`') { " " } else { "" };
            out.push_str(&format!("## {fence}{pad}{path}{pad}{fence}\n\n"));
            previous = Some(&c.path);
        }
        out.push_str(&format!("**{}**\n\n", c.lines()));
        if !c.excerpt.is_empty() {
            // Indented code keeps literal backticks and fences intact.
            for line in c.excerpt.split('\n') {
                out.push_str("    ");
                out.push_str(line);
                out.push('\n');
            }
            out.push('\n');
        }
        out.push_str(&c.body);
        out.push_str("\n\n");
    }
    out
}

impl App {
    pub fn shown_review_mut(&mut self) -> Option<&mut Review> {
        let EditorTab::Review(kind) = self.editor_tab else { return None };
        let i = self.active;
        self.spaces.get_mut(i)?.reviews.iter_mut().find(|r| r.kind() == kind)
    }

    /// Starts a comment on `lines` of the review on screen.
    pub fn start_comment(&mut self, lines: LineRange, tx: &mut Tx) {
        let Some(r) = self.shown_review_mut() else { return };
        let Some(file) = r.diff.as_ref().and_then(|d| d.files().get(lines.file)) else { return };
        // Lines across both sides keep to the side they end on.
        let side = lines.end.side;
        let start = if lines.start.side == side { lines.start.line } else { lines.end.line };
        let (start, end) = (start.min(lines.end.line), start.max(lines.end.line));
        let mut preview = file.hunks.iter().flat_map(|h| &h.lines)
            .filter(|l| l.number(side).is_some_and(|n| (start..=end).contains(&n)))
            .map(|l| l.text.as_str());
        let mut lines: Vec<_> = preview.by_ref().take(4).collect();
        if preview.next().is_some() { lines.push("…"); }
        let excerpt = lines.join("\n");
        let comment = Comment { excerpt, path: file.path().to_owned(), side, start, end, body: String::new() };
        r.comments.draft = Some(Draft { comment, edit: TextEdit::new(""), replaces: None });
        r.reannotate();
        tx.focus_when_shown(INPUT, false);
    }

    pub fn edit_comment(&mut self, i: usize, tx: &mut Tx) {
        let Some(r) = self.shown_review_mut() else { return };
        let Some(c) = r.comments.list.get(i).cloned() else { return };
        let edit = TextEdit::new(&c.body);
        r.comments.draft = Some(Draft { comment: c, edit, replaces: Some(i) });
        r.reannotate();
        tx.focus_when_shown(INPUT, false);
    }

    /// Keeps what was written; with nothing written, it's as if it never started.
    pub fn keep_comment(&mut self, tx: &mut Tx) {
        let Some(r) = self.shown_review_mut() else { return };
        let Some(Draft { mut comment, edit, replaces }) = r.comments.draft.take() else { return };
        comment.body = edit.text.trim().to_owned();
        if !comment.body.is_empty() {
            match replaces.and_then(|i| r.comments.list.get_mut(i)) {
                Some(c) => *c = comment,
                None => r.comments.list.push(comment),
            }
            r.comments.unsaved = true;
        }
        r.reannotate();
        tx.blur();
    }

    pub fn drop_comment_draft(&mut self, tx: &mut Tx) {
        if let Some(r) = self.shown_review_mut() {
            r.comments.draft = None;
            r.reannotate();
        }
        tx.blur();
    }

    pub fn delete_comment(&mut self, i: usize) {
        let Some(r) = self.shown_review_mut() else { return };
        if i < r.comments.list.len() {
            r.comments.list.remove(i);
            r.comments.unsaved = true;
            r.reannotate();
        }
    }

    /// Closes a review, asking first if what was said of it isn't saved.
    pub fn ask_close_review(&mut self, kind: Kind, tx: &mut Tx) {
        let n = self.ws().and_then(|w| w.review(kind)).filter(|r| r.comments.unsaved).map_or(0, |r| r.comments.list.len());
        if n > 0 && !self.confirmed(1 << 61 | kind as u64, tx) {
            self.say(format!("{n} comment{} not saved. Close again to discard {}", if n == 1 { "" } else { "s" }, if n == 1 { "it" } else { "them" }));
            return;
        }
        self.close_review(kind);
    }

    pub fn copy_review_markdown(&mut self, tx: &mut Tx) {
        let Some(review) = self.shown_review() else { return };
        tx.copy(review_markdown(&review.comments.list));
        self.say("Copied review as Markdown");
    }

    /// Asks where, then exports the review's comments as JSON.
    pub fn save_review(&mut self, tx: &mut Tx) {
        let Some(root) = self.ws().map(|w| w.root().clone()) else { return };
        let Some(kind) = self.shown_review().map(Review::kind) else { return };
        let o = FileDialogOptions { title: "Save the review".into(), directory: Some(root.clone()), file_name: Some("review.json".into()), ..Default::default() }
            .filter("JSON", &["json"]);
        tx.save_file(o, move |a: &mut App, answer, _| {
            let Ok(Some(path)) = answer else { return };
            let Some(r) = a.spaces.iter().find(|w| *w.root() == root).and_then(|w| w.review(kind)) else { return };
            let json = review_json(&r.comments.list);
            a.task(move || {
                let error = json.map_err(|e| e.to_string())
                    .and_then(|text| std::fs::write(&path, text).map_err(|e| e.to_string())).err();
                Msg::ReviewWritten { root, kind, path, error }
            });
        });
    }

    pub fn review_written(&mut self, root: &Path, kind: Kind, path: PathBuf, error: Option<String>) {
        match error {
            Some(e) => self.say(format!("{}: {e}", path.display())),
            None => {
                if let Some(r) = self.spaces.iter_mut().find(|w| w.root() == root).and_then(|w| w.reviews.iter_mut().find(|r| r.kind() == kind)) {
                    r.comments.unsaved = false;
                }
                self.say(format!("Saved to {}", path.display()));
            }
        }
    }
}

/// A comment under its line, or the one being written.
pub fn card(a: &App, th: &Theme, ann: &Annotation) -> El {
    let k = &th.kit;
    let Some(r) = a.shown_review() else { return rune::el() };
    let frame = |head: &Comment| col().w_full().padding(ui::L).gap(ui::M).radius(ui::CARD).fill(th.fg.alpha(0.03)).border(1.0, ui::edge(th))
        .child(row().w_full().gap(ui::M).center_y()
            .child(text(head.lines()).font(k.ty.small_medium).color(k.c.text_muted).nowrap()));
    let card = if ann.id == DRAFT {
        let Some(d) = &r.comments.draft else { return rune::el() };
        let field = text_input(&d.edit, k.ty.body).key(INPUT).label("Comment").w_full().min_h(56.0).px(ui::M).py(ui::S)
            .color(th.fg).caret(th.fg, th.selection).placeholder("Say something about these lines", k.c.text_faint)
            .on_edit(|a: &mut App| {
                let EditorTab::Review(kind) = a.editor_tab else { return &mut a.detached_edit };
                let draft = a.spaces.get_mut(a.active).and_then(|w| w.reviews.iter_mut().find(|r| r.kind() == kind)).and_then(|r| r.comments.draft.as_mut());
                draft.map_or(&mut a.detached_edit, |d| &mut d.edit)
            })
            .on_submit(|a: &mut App, _: &mut Tx| {
                if let Some(d) = a.shown_review_mut().and_then(|r| r.comments.draft.as_mut()) {
                    d.edit.insert("\n");
                }
            })
            .on_input_key(|a: &mut App, ev, tx: &mut Tx| match ev.key {
                Key::Enter if ev.mods.cmd => { a.keep_comment(tx); true }
                Key::Escape => { a.drop_comment_draft(tx); true }
                _ => false,
            });
        frame(&d.comment)
            .child(col().w_full().radius(ui::ROUND).fill(th.fg.alpha(0.04)).border(1.0, if d.edit.focused { th.accent } else { ui::edge(th) }).child(field))
            .child(row().w_full().gap(ui::M).center_y()
                .child(ui::note(th, "⌘↩ to keep, esc to drop").grow(1.0).min_w(0.0).truncate())
                .child(ui::button(th, "comment-cancel".into(), "Cancel", false, |a, tx| a.drop_comment_draft(tx)))
                .child(ui::action(th, "comment-keep", "Comment", |a, tx| a.keep_comment(tx))))
    } else {
        let Some((i, c)) = ann.id.parse::<usize>().ok().and_then(|i| Some((i, r.comments.list.get(i)?))) else { return rune::el() };
        frame(c)
            .child(text(c.body.clone()).font(k.ty.body).color(th.fg).wrap().selectable(true))
            .child(row().gap(ui::XS)
                .child(ui::button(th, format!("comment-edit:{i}"), "Edit", false, move |a, tx| a.edit_comment(i, tx)))
                .child(ui::button(th, format!("comment-delete:{i}"), "Delete", false, move |a, _| a.delete_comment(i))))
    };
    col().w_full().px(ui::XL).py(ui::M).fill(th.bg).child(card.max_w(ui::PAGE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_exports_line_anchors_as_json() {
        let c = |path: &str, side, start, end, body: &str| Comment { path: path.into(), side, start, end, body: body.into(), excerpt: String::new() };
        let comments = [
            c("src/b.rs", Side::New, 4, 5, "Use `parse`.\n\nWhy \"raw\"?"),
            c("a.md", Side::New, 2, 2, "Keep this."),
            c("a.md", Side::Old, 2, 2, "Why was this removed?"),
        ];
        let json: serde_json::Value = serde_json::from_str(&review_json(&comments).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({"comments": [
            {"path": "a.md", "side": "old", "line": 2, "body": "Why was this removed?"},
            {"path": "a.md", "line": 2, "body": "Keep this."},
            {"path": "src/b.rs", "start_line": 4, "line": 5, "body": "Use `parse`.\n\nWhy \"raw\"?"},
        ]}));
    }
}
