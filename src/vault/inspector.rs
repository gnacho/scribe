//! The right side: what can be done to the note that is open.
//!
//! Four tabs, after Helion Notes: what to put in it, how the text is, how it
//! is read, and what is known of it. Only what a Markdown file can hold is
//! offered. Helion also paints words and draws boxes around paragraphs;
//! there is no way to write that down in a `.md` that another program would
//! understand, so those buttons are not here.
//!
//! This file only builds the buttons. What they do is in `format.rs`, and
//! who does it is the window, through `Ask`.

use gettextrs::gettext;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::complete::{self, Choice};
use super::format::{self, Edit, Kind};

/// How the editor shows any note: these are the preferences of the
/// application, closer at hand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// Sans, serif, mono.
    pub font: u32,
    pub size: i32,
    pub spacing: f64,
    pub width: i32,
}

/// What a button of this side wants.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Edit(Edit),
    /// Choose a picture and put it at the cursor.
    Image,
    /// A link to this note, which is created if there is none.
    LinkedNote(String),
    LinkTo(String),
    /// A link to a page, or change the one the cursor is in.
    Link,
    NewNote,
    Reading(Reading),
}

const SPACINGS: [f64; 3] = [1.4, 1.7, 2.0];
const WIDTHS: [i32; 3] = [620, 720, 1000];
const SIZES: std::ops::RangeInclusive<i32> = 9..=40;

pub struct Inspector {
    link: gtk4::Button,
    pub root: gtk4::Box,
    stack: gtk4::Stack,
    reading: Rc<Cell<Option<Reading>>>,
    painting: Rc<Cell<bool>>,
    size: gtk4::Label,
    fonts: Vec<gtk4::ToggleButton>,
    spacings: Vec<gtk4::ToggleButton>,
    widths: Vec<gtk4::ToggleButton>,
}

type Run = Rc<dyn Fn(Ask)>;

type Search = Rc<dyn Fn(&str) -> Vec<Choice>>;

/// What the inspector has to know of the note and the vault.
#[derive(Clone)]
pub struct Known {
    /// The notes that go with this text.
    pub notes: Search,
    /// The text that is selected.
    pub selected: Rc<dyn Fn() -> String>,
}

fn column() -> gtk4::Box {
    gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .margin_start(14)
        .margin_end(14)
        .margin_top(4)
        .margin_bottom(16)
        .build()
}

fn group(parent: &gtk4::Box, name: &str) {
    parent.append(
        &gtk4::Label::builder()
            .label(name)
            .xalign(0.0)
            .margin_top(12)
            .margin_bottom(2)
            .css_classes(["vault-section"])
            .build(),
    );
}

fn strip(parent: &gtk4::Box) -> gtk4::Box {
    let row = gtk4::Box::builder().spacing(4).homogeneous(true).build();
    parent.append(&row);
    row
}

/// The label of a small button, in Pango markup.
fn face(markup: &str) -> gtk4::Label {
    gtk4::Label::builder()
        .use_markup(true)
        .label(markup)
        .ellipsize(EllipsizeMode::End)
        .build()
}

fn escape(text: &str) -> String {
    gtk4::glib::markup_escape_text(text).to_string()
}

/// A small button. It does not take the focus: the cursor of the note has to
/// stay where it is for the button to know what to act on.
fn tool(row: &gtk4::Box, run: &Run, markup: &str, hint: &str, ask: Ask) {
    let b = gtk4::Button::builder()
        .child(&face(markup))
        .tooltip_text(hint)
        .focus_on_click(false)
        .css_classes(["vault-tool"])
        .build();
    let run = run.clone();
    b.connect_clicked(move |_| run(ask.clone()));
    row.append(&b);
}

fn wide_face(icon: &str, text: &str) -> gtk4::Box {
    let face = gtk4::Box::builder().spacing(10).build();
    face.append(&gtk4::Image::from_icon_name(icon));
    face.append(
        &gtk4::Label::builder()
            .label(text)
            .xalign(0.0)
            .ellipsize(EllipsizeMode::End)
            .build(),
    );
    face
}

/// A button with a line of its own.
pub fn wide(icon: &str, text: &str) -> gtk4::Button {
    gtk4::Button::builder()
        .child(&wide_face(icon, text))
        .focus_on_click(false)
        .css_classes(["vault-insert"])
        .build()
}

fn action(parent: &gtk4::Box, run: &Run, icon: &str, text: &str, ask: Ask) {
    let b = wide(icon, text);
    b.set_tooltip_text(Some(text));
    let run = run.clone();
    b.connect_clicked(move |_| run(ask.clone()));
    parent.append(&b);
}

fn choice(row: &gtk4::Box, name: &str, hint: &str) -> gtk4::ToggleButton {
    let b = gtk4::ToggleButton::builder()
        .child(&face(&escape(name)))
        .tooltip_text(hint)
        .focus_on_click(false)
        .css_classes(["vault-tool"])
        .build();
    if let Some(first) = row.first_child().and_downcast::<gtk4::ToggleButton>() {
        b.set_group(Some(&first));
    }
    row.append(&b);
    b
}

fn nearest(values: &[f64], to: f64) -> usize {
    (0..values.len())
        .min_by(|a, b| (values[*a] - to).abs().total_cmp(&(values[*b] - to).abs()))
        .unwrap_or(0)
}

fn line(kind: Kind) -> Ask {
    Ask::Edit(Edit::Line(kind))
}

fn insert_tab(run: &Run, known: &Known, link: &gtk4::Button) -> gtk4::Box {
    let page = column();

    group(&page, &gettext("Inside This Note"));
    let name = gtk4::Entry::builder()
        .placeholder_text(gettext("Name of the note"))
        .width_chars(24)
        .build();
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["vault-complete"])
        .visible(false)
        .build();
    let inside = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    inside.append(&name);
    inside.append(&list);
    let popover = gtk4::Popover::builder()
        .child(&inside)
        .width_request(280)
        .build();
    // The notes there are already: linking to one is not creating another.
    let shown: Rc<RefCell<Vec<Choice>>> = Rc::default();
    name.connect_changed({
        let (notes, shown, list) = (known.notes.clone(), shown.clone(), list.clone());
        move |entry| {
            let text = entry.text();
            let found = if text.trim().is_empty() {
                Vec::new()
            } else {
                notes(&text)
            };
            complete::fill(&list, &found);
            list.set_visible(!found.is_empty());
            *shown.borrow_mut() = found;
        }
    });
    list.connect_row_activated({
        let run = run.clone();
        let popover = popover.downgrade();
        move |_, row| {
            let choice = shown.borrow().get(row.index() as usize).cloned();
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            if let Some(choice) = choice {
                run(Ask::LinkTo(choice.target));
            }
        }
    });
    popover.connect_show({
        let (name, selected) = (name.clone(), known.selected.clone());
        move |_| {
            let text = selected();
            let text = text.trim();
            name.set_text(if text.contains('\n') { "" } else { text });
            name.select_region(0, -1);
            name.grab_focus();
        }
    });
    let linked = gtk4::MenuButton::builder()
        .child(&wide_face(
            "document-new-symbolic",
            &gettext("New Linked Note…"),
        ))
        .popover(&popover)
        .css_classes(["vault-linked"])
        .build();
    name.connect_activate({
        let run = run.clone();
        let popover = popover.downgrade();
        move |entry| {
            let text = entry.text().trim().to_string();
            if text.is_empty() {
                return;
            }
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            run(Ask::LinkedNote(text));
        }
    });
    page.append(&linked);
    let row = strip(&page);
    let text = gettext("Link to a Note");
    tool(
        &row,
        run,
        &format!("[[ ]]  {}", escape(&text)),
        &text,
        Ask::Edit(Edit::NoteLink),
    );

    group(&page, &gettext("Blocks"));
    for (icon, text, ask) in [
        (
            "view-grid-symbolic",
            gettext("Table"),
            Ask::Edit(format::table(&gettext("Column"))),
        ),
        (
            "text-x-generic-symbolic",
            gettext("Code Block"),
            Ask::Edit(Edit::Code),
        ),
        ("image-x-generic-symbolic", gettext("Image…"), Ask::Image),
    ] {
        action(&page, run, icon, &text, ask);
    }

    group(&page, &gettext("Lists"));
    let row = strip(&page);
    for (text, kind) in [
        (gettext("Bullets"), Kind::Bullet),
        (gettext("Numbers"), Kind::Number),
        (gettext("Tasks"), Kind::Task),
    ] {
        tool(&row, run, &escape(&text), &text, line(kind));
    }

    group(&page, &gettext("At the Cursor"));
    link.connect_clicked({
        let run = run.clone();
        move |_| run(Ask::Link)
    });
    page.append(link);
    for (icon, text, ask) in [
        (
            "x-office-calendar-symbolic",
            gettext("Today's Date"),
            // Filled in when pressed: the window may be open for days.
            Ask::Edit(Edit::Inline(String::new())),
        ),
        (
            "list-remove-symbolic",
            gettext("Divider"),
            Ask::Edit(format::rule()),
        ),
    ] {
        action(&page, run, icon, &text, ask);
    }

    group(&page, &gettext("Documents"));
    action(
        &page,
        run,
        "document-new-symbolic",
        &gettext("New Note"),
        Ask::NewNote,
    );
    page
}

fn format_tab(run: &Run) -> gtk4::Box {
    let page = column();

    group(&page, &gettext("Headings"));
    let row = strip(&page);
    for level in 1..=6u8 {
        tool(
            &row,
            run,
            &format!("<b>H{level}</b>"),
            &gettext("Heading {}").replace("{}", &level.to_string()),
            line(Kind::Heading(level)),
        );
    }

    group(&page, &gettext("Text"));
    let row = strip(&page);
    for (markup, hint, mark) in [
        ("<b>B</b>", gettext("Bold"), "**"),
        ("<i>I</i>", gettext("Italic"), "*"),
        ("<s>S</s>", gettext("Strikethrough"), "~~"),
        ("&lt;/&gt;", gettext("Code"), "`"),
    ] {
        tool(&row, run, markup, &hint, Ask::Edit(Edit::Mark(mark)));
    }

    let row = strip(&page);
    let (task, list) = (gettext("Task"), gettext("List"));
    for (sign, text, hint, kind) in [
        ("☑", &task, gettext("Task"), Kind::Task),
        ("•", &list, gettext("Bulleted List"), Kind::Bullet),
        ("1.", &list, gettext("Numbered List"), Kind::Number),
    ] {
        tool(
            &row,
            run,
            &format!("{sign}  {}", escape(text)),
            &hint,
            line(kind),
        );
    }

    group(&page, &gettext("Paragraph"));
    let row = strip(&page);
    let (body, quote) = (gettext("Body"), gettext("Quote"));
    tool(
        &row,
        run,
        &escape(&body),
        &gettext("Plain Text"),
        line(Kind::Body),
    );
    tool(&row, run, &escape(&quote), &quote, line(Kind::Quote));
    let row = strip(&page);
    tool(
        &row,
        run,
        "⇤",
        &gettext("Move the List Item Out"),
        Ask::Edit(Edit::Outdent),
    );
    tool(
        &row,
        run,
        "⇥",
        &gettext("Move the List Item In"),
        Ask::Edit(Edit::Indent),
    );
    page
}

impl Inspector {
    /// `look` goes at the top of the "Style" tab and `info` is the whole of
    /// the last one: both are about the notebook and the note, which is what
    /// the panel knows.
    pub fn new(
        run: impl Fn(Ask) + 'static,
        known: Known,
        look: &impl IsA<gtk4::Widget>,
        info: &impl IsA<gtk4::Widget>,
    ) -> Inspector {
        let run: Run = Rc::new(run);
        let reading: Rc<Cell<Option<Reading>>> = Rc::new(Cell::new(None));
        let painting = Rc::new(Cell::new(false));

        // ------------------------------ style -----------------------------
        let style = column();
        style.append(look);
        group(&style, &gettext("Font"));
        let row = strip(&style);
        let fonts: Vec<_> = ["Sans", "Serif", "Mono"]
            .iter()
            .map(|name| choice(&row, name, name))
            .collect();

        group(&style, &gettext("Text Size"));
        let row = strip(&style);
        let size = gtk4::Label::new(None);
        for step in [-1, 1] {
            let b = gtk4::Button::builder()
                .icon_name(if step < 0 {
                    "list-remove-symbolic"
                } else {
                    "list-add-symbolic"
                })
                .tooltip_text(if step < 0 {
                    gettext("Smaller Text")
                } else {
                    gettext("Larger Text")
                })
                .focus_on_click(false)
                .css_classes(["vault-tool"])
                .build();
            let (run, reading) = (run.clone(), reading.clone());
            b.connect_clicked(move |_| {
                if let Some(now) = reading.get() {
                    let size = (now.size + step).clamp(*SIZES.start(), *SIZES.end());
                    run(Ask::Reading(Reading { size, ..now }));
                }
            });
            row.append(&b);
            if step < 0 {
                row.append(&size);
            }
        }

        group(&style, &gettext("Line Spacing"));
        let row = strip(&style);
        let spacings: Vec<_> = [gettext("Tight"), gettext("Normal"), gettext("Loose")]
            .iter()
            .map(|name| choice(&row, name, name))
            .collect();

        group(&style, &gettext("Page Width"));
        let row = strip(&style);
        let widths: Vec<_> = [gettext("Narrow"), gettext("Normal"), gettext("Wide")]
            .iter()
            .map(|name| choice(&row, name, name))
            .collect();

        style.append(
            &gtk4::Label::builder()
                .label(gettext(
                    "Font, size, spacing and width apply to every note.",
                ))
                .wrap(true)
                .xalign(0.0)
                .margin_top(8)
                .css_classes(["dim-label", "caption"])
                .build(),
        );

        type Change = fn(Reading, usize) -> Reading;
        let changes: [(&Vec<gtk4::ToggleButton>, Change); 3] = [
            (&fonts, |r, i| Reading {
                font: i as u32,
                ..r
            }),
            (&spacings, |r, i| Reading {
                spacing: SPACINGS[i],
                ..r
            }),
            (&widths, |r, i| Reading {
                width: WIDTHS[i],
                ..r
            }),
        ];
        for (buttons, change) in changes {
            for (i, b) in buttons.iter().enumerate() {
                let (run, reading) = (run.clone(), reading.clone());
                let painting = painting.clone();
                b.connect_toggled(move |b| {
                    if painting.get() || !b.is_active() {
                        return;
                    }
                    if let Some(now) = reading.get() {
                        run(Ask::Reading(change(now, i)));
                    }
                });
            }
        }

        // ------------------------------ tabs ------------------------------
        let link = wide("insert-link-symbolic", "");
        let stack = gtk4::Stack::builder()
            .transition_type(gtk4::StackTransitionType::Crossfade)
            .vexpand(true)
            .build();
        let tabs = gtk4::Box::builder()
            .spacing(2)
            .homogeneous(true)
            .margin_start(10)
            .margin_end(10)
            .margin_top(10)
            .margin_bottom(8)
            .css_classes(["vault-tabs"])
            .build();
        let pages: [(&str, String, gtk4::Widget); 4] = [
            (
                "insert",
                gettext("Insert"),
                insert_tab(&run, &known, &link).upcast(),
            ),
            ("format", gettext("Format"), format_tab(&run).upcast()),
            ("style", gettext("Style"), style.upcast()),
            ("info", gettext("Info"), info.clone().upcast()),
        ];
        for (name, title, page) in pages {
            stack.add_named(
                &gtk4::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk4::PolicyType::Never)
                    .child(&page)
                    .build(),
                Some(name),
            );
            let tab = choice(&tabs, &title, &title);
            tab.set_css_classes(&["flat"]);
            tab.set_active(name == "format");
            let stack = stack.downgrade();
            tab.connect_toggled(move |b| {
                if let (true, Some(stack)) = (b.is_active(), stack.upgrade()) {
                    stack.set_visible_child_name(name);
                }
            });
        }
        stack.set_visible_child_name("format");

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.set_width_request(304);
        root.add_css_class("vault-inspector");
        root.append(&tabs);
        root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        root.append(&stack);

        let inspector = Inspector {
            link,
            root,
            stack,
            reading,
            painting,
            size,
            fonts,
            spacings,
            widths,
        };
        inspector.show_link(false);
        inspector
    }

    /// Say what the "Link" button does: whether the cursor is in a link.
    pub fn show_link(&self, inside: bool) {
        let text = if inside {
            gettext("Edit Link…")
        } else {
            gettext("Link")
        };
        if self.link.tooltip_text().is_some_and(|t| t == text) {
            return;
        }
        self.link.set_tooltip_text(Some(&text));
        self.link
            .set_child(Some(&wide_face("insert-link-symbolic", &text)));
    }

    /// The tab on screen: `insert`, `format`, `style` or `info`.
    pub fn tab(&self) -> String {
        self.stack
            .visible_child_name()
            .map(|n| n.to_string())
            .unwrap_or_default()
    }

    /// Press the buttons that say how notes are read now.
    pub fn show_reading(&self, now: Reading) {
        self.reading.set(Some(now));
        self.painting.set(true);
        self.size.set_label(&now.size.to_string());
        let widths = WIDTHS.map(f64::from);
        for (buttons, at) in [
            (&self.fonts, now.font as usize),
            (&self.spacings, nearest(&SPACINGS, now.spacing)),
            (&self.widths, nearest(&widths, f64::from(now.width))),
        ] {
            if let Some(b) = buttons.get(at) {
                b.set_active(true);
            }
        }
        self.painting.set(false);
    }
}
