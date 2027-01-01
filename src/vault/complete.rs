//! Names of notes to choose from while a `[[link]]` is being written.
//!
//! A popover of our own and not the completion of GtkSourceView: that one
//! works by words, and the name of a note has spaces in it.

use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A note that can be linked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// How the note is called.
    pub name: String,
    /// What goes between the brackets.
    pub target: String,
    /// The notebook it is in, empty at the top of the vault.
    pub place: String,
}

pub const MOST: usize = 8;

/// Lower case and without accents: "domotica" finds "Domótica".
pub fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// The notes that go with what is written, the closest first.
pub fn matches(all: &[Choice], query: &str) -> Vec<Choice> {
    let query = fold(query.trim());
    let mut found: Vec<(u8, String, &Choice)> = all
        .iter()
        .filter_map(|c| {
            let name = fold(&c.name);
            let rank = if name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else if name.split_whitespace().any(|w| w.starts_with(&query)) {
                2
            } else if name.contains(&query) || fold(&c.target).contains(&query) {
                3
            } else {
                return None;
            };
            Some((rank, name, c))
        })
        .collect();
    found.sort_by(|a, b| (a.0, &a.1, &a.2.place).cmp(&(b.0, &b.1, &b.2.place)));
    found
        .into_iter()
        .take(MOST)
        .map(|(_, _, c)| c.clone())
        .collect()
}

/// What is written of a link that is still open, given the line up to the
/// cursor.
pub fn open_link(before: &str) -> Option<&str> {
    let inside = &before[before.rfind("[[")? + 2..];
    // After a bar or a hash it is no longer the name of the note.
    (!inside.contains(['[', ']', '|', '#'])).then_some(inside)
}

/// The line of a note in a list to choose from.
pub fn row(choice: &Choice) -> gtk4::Box {
    let line = gtk4::Box::builder().spacing(10).build();
    line.append(
        &gtk4::Label::builder()
            .label(&choice.name)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(EllipsizeMode::End)
            .max_width_chars(34)
            .build(),
    );
    if !choice.place.is_empty() {
        line.append(
            &gtk4::Label::builder()
                .label(&choice.place)
                .ellipsize(EllipsizeMode::Start)
                .max_width_chars(18)
                .css_classes(["dim-label", "caption"])
                .build(),
        );
    }
    line
}

/// Put other notes in a list.
pub fn fill(list: &gtk4::ListBox, choices: &[Choice]) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    for choice in choices {
        list.append(&row(choice));
    }
}

struct Popup {
    view: glib::WeakRef<gtk4::TextView>,
    popover: gtk4::Popover,
    list: gtk4::ListBox,
    shown: RefCell<Vec<Choice>>,
    names: Box<dyn Fn() -> Vec<Choice>>,
    waiting: Cell<bool>,
    /// The text changed since the last look: moving around a link that is
    /// already written does not open the list, writing in one does.
    written: Cell<bool>,
}

impl Popup {
    /// The line up to the cursor, and where the cursor is.
    fn before(&self) -> Option<(String, gtk4::TextIter)> {
        let buffer = self.view.upgrade()?.buffer();
        if buffer.has_selection() {
            return None;
        }
        let at = buffer.iter_at_offset(buffer.cursor_position());
        let mut start = at;
        start.set_line_offset(0);
        Some((buffer.text(&start, &at, true).to_string(), at))
    }

    fn look(&self) {
        let written = self.written.replace(false);
        let Some(view) = self.view.upgrade() else {
            return;
        };
        let found = self
            .before()
            .filter(|_| view.is_focus() && (written || self.popover.is_visible()))
            .and_then(|(line, at)| {
                let query = open_link(&line)?;
                let found = matches(&(self.names)(), query);
                (!found.is_empty()).then_some((found, at))
            });
        let Some((found, at)) = found else {
            self.popover.popdown();
            return;
        };
        fill(&self.list, &found);
        self.list.select_row(self.list.row_at_index(0).as_ref());
        *self.shown.borrow_mut() = found;
        let place = view.iter_location(&at);
        let (x, y) =
            view.buffer_to_window_coords(gtk4::TextWindowType::Widget, place.x(), place.y());
        self.popover
            .set_pointing_to(Some(&gdk4::Rectangle::new(x, y, 1, place.height())));
        self.popover.popup();
    }

    fn step(&self, by: i32) {
        let count = self.shown.borrow().len() as i32;
        let now = self.list.selected_row().map_or(0, |r| r.index());
        let next = (now + by).rem_euclid(count.max(1));
        self.list.select_row(self.list.row_at_index(next).as_ref());
    }

    fn accept(&self, index: i32) {
        let choice = self.shown.borrow().get(index as usize).cloned();
        self.popover.popdown();
        let (Some(choice), Some((line, at)), Some(view)) =
            (choice, self.before(), self.view.upgrade())
        else {
            return;
        };
        let Some(query) = open_link(&line) else {
            return;
        };
        let buffer = view.buffer();
        let end = at.offset();
        let start = end - query.chars().count() as i32;
        let mut after = at;
        after.forward_chars(2);
        let closed = buffer.text(&at, &after, true) == "]]";
        buffer.begin_user_action();
        let (mut a, mut b) = (buffer.iter_at_offset(start), buffer.iter_at_offset(end));
        buffer.delete(&mut a, &mut b);
        let close = if closed { "" } else { "]]" };
        buffer.insert(&mut a, &format!("{}{close}", choice.target));
        buffer.end_user_action();
        let done = start + choice.target.chars().count() as i32 + 2;
        buffer.place_cursor(&buffer.iter_at_offset(done));
        view.grab_focus();
    }
}

/// Offer the notes of `names` in this view. With no names there is nothing to
/// offer, which is how it is with no vault.
pub fn attach(view: &impl IsA<gtk4::TextView>, names: impl Fn() -> Vec<Choice> + 'static) {
    let view = view.upcast_ref::<gtk4::TextView>();
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::Single)
        .css_classes(["vault-complete"])
        .build();
    // The focus stays in the text: it is still being written.
    let popover = gtk4::Popover::builder()
        .child(&list)
        .autohide(false)
        .has_arrow(false)
        .can_focus(false)
        .position(gtk4::PositionType::Bottom)
        .halign(gtk4::Align::Start)
        .width_request(280)
        .build();
    popover.set_parent(view);
    view.connect_destroy({
        let popover = popover.clone();
        move |_| popover.unparent()
    });

    let popup = Rc::new(Popup {
        view: view.downgrade(),
        popover,
        list,
        shown: RefCell::default(),
        names: Box::new(names),
        waiting: Cell::new(false),
        written: Cell::new(false),
    });
    popup.list.connect_row_activated({
        let popup = Rc::downgrade(&popup);
        move |_, row| {
            let (popup, index) = (popup.clone(), row.index());
            // Not from inside the click: the list is filled again by it.
            glib::idle_add_local_once(move || {
                if let Some(popup) = popup.upgrade() {
                    popup.accept(index);
                }
            });
        }
    });

    // Once per turn of the loop, and with the cursor already in its place.
    let soon = {
        let popup = Rc::downgrade(&popup);
        move |written: bool| {
            let Some(p) = popup.upgrade() else { return };
            if written {
                p.written.set(true);
            }
            if p.waiting.replace(true) {
                return;
            }
            let popup = popup.clone();
            glib::idle_add_local_once(move || {
                if let Some(popup) = popup.upgrade() {
                    popup.waiting.set(false);
                    popup.look();
                }
            });
        }
    };
    let buffer = view.buffer();
    buffer.connect_changed({
        let soon = soon.clone();
        move |_| soon(true)
    });
    buffer.connect_cursor_position_notify(move |_| soon(false));

    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    // The controller holds the popup, and the view holds the controller.
    keys.connect_key_pressed({
        let popup = popup.clone();
        move |_, key, _, state| {
            use gdk4::{Key, ModifierType};
            if !popup.popover.is_visible()
                || state.intersects(ModifierType::CONTROL_MASK | ModifierType::ALT_MASK)
            {
                return glib::Propagation::Proceed;
            }
            match key {
                Key::Down => popup.step(1),
                Key::Up => popup.step(-1),
                Key::Escape => popup.popover.popdown(),
                Key::Return | Key::KP_Enter | Key::Tab => {
                    popup.accept(popup.list.selected_row().map_or(0, |r| r.index()))
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    });
    view.add_controller(keys);
    let focus = gtk4::EventControllerFocus::new();
    focus.connect_leave(move |_| popup.popover.popdown());
    view.add_controller(focus);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(name: &str, place: &str) -> Choice {
        Choice {
            name: name.to_string(),
            target: name.to_string(),
            place: place.to_string(),
        }
    }

    #[test]
    fn the_closest_name_goes_first() {
        let all = [
            note("Mi casa", ""),
            note("Ocaso", ""),
            note("Casa", "B"),
            note("Casa", "A"),
            note("Casas", ""),
            note("Otra", ""),
        ];
        let names: Vec<_> = matches(&all, "casa")
            .into_iter()
            .map(|c| format!("{}/{}", c.place, c.name))
            .collect();
        assert_eq!(names, ["A/Casa", "B/Casa", "/Casas", "/Mi casa"]);
        assert_eq!(matches(&[note("Domótica", "")], "DOMOTICA").len(), 1);
        assert_eq!(matches(&all, "").len(), all.len());
    }

    #[test]
    fn a_link_is_open_until_it_is_closed() {
        assert_eq!(open_link("ver [[Mi no"), Some("Mi no"));
        assert_eq!(open_link("[["), Some(""));
        assert_eq!(open_link("ver [[Plan]] y"), None);
        assert_eq!(open_link("[[a]] y [[b"), Some("b"));
        assert_eq!(open_link("[[Plan|otr"), None);
        assert_eq!(open_link("[[Plan#par"), None);
        assert_eq!(open_link("nada"), None);
    }
}
