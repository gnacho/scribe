//! Links, to pages and to notes: what the "Link" button does.
//!
//! The marks of a link are never shown in the editor, so there is nowhere to
//! write the address of one by hand: it is asked for, and the same button
//! changes the link the cursor is in.

use super::format::Edit;
use gettextrs::gettext;
use gtk4::gio;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;

/// A link there is, or the place for one.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WebLink {
    /// Where it starts, in characters, and what is written there now.
    from: i32,
    old: String,
    pub text: String,
    pub address: String,
    pub exists: bool,
    /// It is a `[[link]]`, and the address is the name of a note.
    pub to_note: bool,
}

/// What the button has to work on. `links` are the ones of the note: the bytes
/// each takes and where it goes.
pub fn here(
    note: &str,
    (start, end): (i32, i32),
    links: impl IntoIterator<Item = (std::ops::Range<usize>, String)>,
) -> WebLink {
    for link in super::parse_wikilinks(note) {
        if link.start as i32 <= start && end <= link.end as i32 {
            let old: String = note
                .chars()
                .skip(link.start)
                .take(link.end - link.start)
                .collect();
            let inside = old.trim_start_matches('[').trim_end_matches(']');
            let (address, text) = inside.split_once('|').unwrap_or((inside, inside));
            return WebLink {
                from: link.start as i32,
                text: text.trim().to_string(),
                address: address.trim().to_string(),
                exists: true,
                to_note: true,
                old,
            };
        }
    }
    let chars = |bytes: usize| note[..bytes].chars().count() as i32;
    for (range, address) in links {
        let (from, to) = (chars(range.start), chars(range.end));
        if from <= start && end <= to {
            let old = &note[range];
            let text = match old.strip_prefix('[') {
                Some(inside) => inside
                    .rfind("](")
                    .or_else(|| inside.rfind("]["))
                    .or_else(|| inside.rfind(']'))
                    .map_or(inside, |at| &inside[..at]),
                None => old.trim_start_matches('<').trim_end_matches('>'),
            };
            return WebLink {
                from,
                old: old.to_string(),
                text: text.to_string(),
                address,
                exists: true,
                to_note: false,
            };
        }
    }
    let selected: String = note
        .chars()
        .skip(start as usize)
        .take((end - start) as usize)
        .collect();
    let text = selected.trim();
    // A link is of one paragraph. What does not fit stays, with it after.
    if text.is_empty() || text.contains('\n') {
        return WebLink {
            from: end,
            ..WebLink::default()
        };
    }
    let before = selected.chars().take_while(|c| c.is_whitespace()).count();
    WebLink {
        from: start + before as i32,
        old: text.to_string(),
        text: text.to_string(),
        address: if is_address(text) {
            complete(text)
        } else {
            String::new()
        },
        exists: false,
        to_note: false,
    }
}

/// Is this, as it is, the address of a page?
pub fn is_address(text: &str) -> bool {
    let lower = text.to_lowercase();
    !text.contains(char::is_whitespace)
        && ["https://", "http://", "www."]
            .iter()
            .any(|p| lower.strip_prefix(p).is_some_and(|rest| !rest.is_empty()))
}

/// The address with what people leave out of it.
fn complete(address: &str) -> String {
    let address = address.trim();
    let host = address.split(['/', '?', '#']).next().unwrap_or("");
    let has_scheme = address.split_once(':').is_some_and(|(s, rest)| {
        !s.contains('.')
            && !rest.starts_with(|c: char| c.is_ascii_digit())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '+')
    });
    if has_scheme || host.contains(char::is_whitespace) || host.starts_with('.') {
        address.to_string()
    } else if host.contains('@') {
        format!("mailto:{address}")
    } else if host.contains('.') && !host.to_lowercase().ends_with(".md") {
        // What is at home seldom has a certificate.
        let name = host.split(':').next().unwrap_or("");
        let at_home = host.contains(':')
            || name.ends_with(".local")
            || name.parse::<std::net::Ipv4Addr>().is_ok();
        format!("{}://{address}", if at_home { "http" } else { "https" })
    } else {
        address.to_string()
    }
}

/// The same for a link to another note.
fn written_to_note(text: &str, note: &str) -> String {
    let clean = |s: &str| s.replace(['[', ']', '|', '\n'], " ").trim().to_string();
    let (text, note) = (clean(text), clean(note));
    if note.is_empty() {
        text
    } else if text.is_empty() || text == note {
        format!("[[{note}]]")
    } else {
        format!("[[{note}|{text}]]")
    }
}

/// The link, as it is written in the note.
fn written(text: &str, address: &str) -> String {
    let text = text.trim();
    let address = complete(address).replace('<', "%3C").replace('>', "%3E");
    if address.is_empty() {
        return text.to_string();
    }
    let on_its_own = text.is_empty() || text == address;
    let is_web = address.starts_with("https://") || address.starts_with("http://");
    if on_its_own && is_web && !address.contains(char::is_whitespace) {
        return format!("<{address}>");
    }
    let text = if text.is_empty() { &address } else { text };
    let mut open = 0;
    let balanced = text.chars().all(|c| {
        open += match c {
            '[' => 1,
            ']' => -1,
            _ => 0,
        };
        open >= 0
    }) && open == 0;
    let text = if balanced || text.contains('\\') {
        text.to_string()
    } else {
        text.replace('[', "\\[").replace(']', "\\]")
    };
    if address.contains(|c: char| c.is_whitespace() || c == '(' || c == ')') {
        format!("[{text}](<{address}>)")
    } else {
        format!("[{text}]({address})")
    }
}

impl WebLink {
    /// Write it with this text and this address. With no address, the text
    /// stays and is no longer a link.
    pub fn put(&self, text: &str, address: &str) -> Edit {
        Edit::Over {
            from: self.from,
            old: self.old.clone(),
            text: if self.to_note {
                // A text that only repeated the name follows it.
                let text = if text == self.text && text == self.address && !address.is_empty() {
                    ""
                } else {
                    text
                };
                written_to_note(text, address)
            } else {
                written(text, address)
            },
        }
    }
}

/// Make a link of what is selected, asking for what is missing.
pub fn ask(window: &gtk4::Window, link: WebLink, done: Rc<dyn Fn(&Edit)>) {
    if !link.exists && !link.address.is_empty() {
        done(&link.put(&link.text, &link.address));
        return;
    }
    let text = adw::EntryRow::builder()
        .title(gettext("Text"))
        .text(&link.text)
        .activates_default(true)
        .build();
    let address = adw::EntryRow::builder()
        .title(if link.to_note {
            gettext("Note")
        } else {
            gettext("Address")
        })
        .text(&link.address)
        .input_purpose(gtk4::InputPurpose::Url)
        .activates_default(true)
        .build();
    let rows = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .width_request(340)
        .build();
    rows.append(&text);
    rows.append(&address);
    let title = if link.exists {
        gettext("Edit Link")
    } else {
        gettext("Add Link")
    };
    let dialog = adw::MessageDialog::new(Some(window), Some(&title), None);
    dialog.set_extra_child(Some(&rows));
    dialog.add_response("cancel", &gettext("_Cancel"));
    if link.exists {
        dialog.add_response("remove", &gettext("_Remove Link"));
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    }
    dialog.add_response(
        "put",
        &if link.exists {
            gettext("_Save")
        } else {
            gettext("_Add")
        },
    );
    dialog.set_response_appearance("put", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("put"));
    dialog.set_close_response("cancel");
    dialog.set_response_enabled("put", !link.address.is_empty());
    address.connect_changed({
        let dialog = dialog.downgrade();
        move |address| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_enabled("put", !address.text().trim().is_empty());
            }
        }
    });
    // Most of the time the address has just been copied from the browser.
    if link.address.is_empty() {
        let address = address.downgrade();
        window
            .clipboard()
            .read_text_async(gio::Cancellable::NONE, move |copied| {
                let (Ok(Some(copied)), Some(address)) = (copied, address.upgrade()) else {
                    return;
                };
                if address.text().is_empty() && is_address(copied.trim()) {
                    address.set_text(copied.trim());
                    address.select_region(0, -1);
                }
            });
    }
    gtk4::prelude::GtkWindowExt::set_focus(
        &dialog,
        Some(if link.text.is_empty() {
            &text
        } else {
            &address
        }),
    );
    let fields = (text, address);
    dialog.choose(gio::Cancellable::NONE, move |response| {
        let (text, address) = (fields.0.text(), fields.1.text());
        match response.as_str() {
            "put" if !address.trim().is_empty() => done(&link.put(&text, &address)),
            "remove" => done(&link.put(&text, "")),
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_seen() {
        let web = "https://a.org/x_y";
        assert_eq!(written("", web), "<https://a.org/x_y>");
        assert_eq!(written(web, web), "<https://a.org/x_y>");
        assert_eq!(
            written("www.a.org", "www.a.org"),
            "[www.a.org](https://www.a.org)"
        );
        assert_eq!(written("page", "a.org/b"), "[page](https://a.org/b)");
        assert_eq!(written("me", "me@a.org"), "[me](mailto:me@a.org)");
        assert_eq!(
            written("", "me@a.org"),
            "[mailto:me@a.org](mailto:me@a.org)"
        );
        assert_eq!(written("a]b", web), "[a\\]b](https://a.org/x_y)");
        assert_eq!(
            written("w", "https://a.org/b_(c)"),
            "[w](<https://a.org/b_(c)>)"
        );
        assert_eq!(written("other", "other.md"), "[other](other.md)");
        assert_eq!(
            written("pc", "a.local:8080/x"),
            "[pc](http://a.local:8080/x)"
        );
        assert_eq!(written("nas", "192.168.1.2"), "[nas](http://192.168.1.2)");
        assert_eq!(written("page", ""), "page");
    }

    #[test]
    fn a_link_to_a_note_is_changed_as_one() {
        let change = |note: &str, text: &str, address: &str| {
            let link = here(note, (3, 3), []);
            assert!(link.exists && link.to_note);
            match link.put(text, address) {
                Edit::Over { text, .. } => text,
                other => panic!("{other:?}"),
            }
        };
        let plain = here("[[Docker]]", (3, 3), []);
        assert_eq!(
            (plain.text.as_str(), plain.address.as_str()),
            ("Docker", "Docker")
        );
        assert_eq!(change("[[Docker]]", "Docker", "Podman"), "[[Podman]]");
        assert_eq!(change("[[Docker]]", "this", "Docker"), "[[Docker|this]]");
        assert_eq!(
            change("[[Docker#Use|this]]", "this", "Docker#Use"),
            "[[Docker#Use|this]]"
        );
        assert_eq!(change("[[Docker|this]]", "this", ""), "this");
        assert_eq!(change("[[Docker]]", "Docker", ""), "Docker");
    }

    #[test]
    fn it_works_on_the_selection_or_on_the_link_there_is() {
        let none = || Vec::<(std::ops::Range<usize>, String)>::new();
        let link = here("día uno ", (4, 8), none());
        assert_eq!((link.from, link.text.as_str()), (4, "uno"));
        assert!(link.address.is_empty() && !link.exists);
        assert_eq!(
            here("www.a.org", (0, 9), none()).address,
            "https://www.a.org"
        );
        let lines = here("a\nb", (0, 3), none());
        assert_eq!((lines.from, lines.old.as_str()), (3, ""));

        let note = "día [uno](http://a.org) y";
        let there = vec![(5..24, "http://a.org".to_string())];
        let link = here(note, (6, 6), there.clone());
        assert!(link.exists);
        assert_eq!((link.from, link.text.as_str()), (4, "uno"));
        assert_eq!(link.old, "[uno](http://a.org)");
        assert!(!here(note, (0, 6), there).exists);
    }
}
