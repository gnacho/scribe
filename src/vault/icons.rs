//! The icons of Lucide, and the dialog to choose one among all of them.
//!
//! They are drawn here, from their own geometry, and not as icons of the
//! theme: GTK fills the outline of a symbolic icon, and these are strokes.
//! Drawn by hand they take the color of the text around them, at any size and
//! whatever the theme is. `scripts/update-lucide.py` writes the list.

use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{glib, graphene, gsk};
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

/// An icon: its name, the words it is found by and its drawing.
#[derive(Debug)]
pub struct Icon {
    pub name: &'static str,
    words: &'static str,
    path: &'static str,
}

/// All of them, by name.
pub fn all() -> &'static [Icon] {
    static ALL: OnceLock<Vec<Icon>> = OnceLock::new();
    ALL.get_or_init(|| {
        include_str!("../../data/lucide/icons.tsv")
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\t');
                Some(Icon {
                    name: parts.next()?,
                    words: parts.next()?,
                    path: parts.next()?,
                })
            })
            .collect()
    })
}

pub fn find(name: &str) -> Option<&'static Icon> {
    let all = all();
    all.binary_search_by(|i| i.name.cmp(name))
        .ok()
        .map(|at| &all[at])
}

/// Spanish words and the English ones the icons are described with.
fn spanish() -> &'static [(String, Vec<&'static str>)] {
    static WORDS: OnceLock<Vec<(String, Vec<&'static str>)>> = OnceLock::new();
    WORDS.get_or_init(|| {
        include_str!("../../data/lucide/words-es.tsv")
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(es, en)| (super::complete::fold(es), en.split(',').collect()))
            .collect()
    })
}

/// How well an icon goes with a word, the lower the better.
fn rank(icon: &Icon, query: &str, exact: bool) -> Option<u8> {
    let starts = |w: &str| {
        if exact {
            w == query
        } else {
            w.starts_with(query)
        }
    };
    if icon.name == query {
        Some(0)
    } else if icon.name.split('-').any(starts) || icon.name.replace('-', " ").starts_with(query) {
        Some(1)
    } else if icon.words.split(',').any(|w| w == query) {
        Some(2)
    } else if icon.words.split([',', ' ']).any(starts) {
        Some(3)
    } else {
        None
    }
}

/// The icons that go with what is written, the closest first.
pub fn search(query: &str) -> Vec<&'static Icon> {
    let query = super::complete::fold(query.trim());
    if query.is_empty() {
        return all().iter().collect();
    }
    // "herramientas" is also "herramienta".
    let translated: Vec<&str> = spanish()
        .iter()
        .filter(|(es, _)| {
            (query.chars().count() > 2 && es.starts_with(&query))
                || *es == query
                || query.strip_suffix("es") == Some(es)
                || query.strip_suffix('s') == Some(es)
        })
        .flat_map(|(_, en)| en.iter().copied())
        .collect();
    let mut found: Vec<(u8, &Icon)> = all()
        .iter()
        .filter_map(|icon| {
            let own = rank(icon, &query, false);
            let other = translated.iter().filter_map(|w| rank(icon, w, true)).min();
            Some((own.into_iter().chain(other).min()?, icon))
        })
        .collect();
    found.sort_by_key(|(rank, icon)| (*rank, icon.name));
    found.into_iter().map(|(_, icon)| icon).collect()
}

/// The ones shown before looking for more: some of each subject.
pub const AT_HAND: &[&str] = &[
    "folder",
    "notebook-pen",
    "book-open",
    "star",
    "heart",
    "house",
    "sofa",
    "chef-hat",
    "paw-print",
    "hammer",
    "wrench",
    "drill",
    "paint-roller",
    "wallet",
    "piggy-bank",
    "receipt",
    "chart-line",
    "app-window",
    "smartphone",
    "code",
    "server",
    "wifi",
    "briefcase",
    "calendar",
    "users",
    "graduation-cap",
    "heart-pulse",
    "dumbbell",
    "utensils",
    "plane",
    "car",
    "sprout",
    "eighth-notes",
    "film",
    "gamepad-2",
    "camera",
    "lightbulb",
    "lock",
    "rocket",
];

/// The subjects of the dialog and what is in each.
fn subjects() -> Vec<(String, &'static str)> {
    vec![
        (
            gettext("Home"),
            "house bed sofa lamp bath shower-head washing-machine refrigerator microwave \
             door-open key baby dog cat armchair heater air-vent lightbulb plug \
             shopping-cart fence house-wifi",
        ),
        (
            gettext("DIY"),
            "hammer wrench drill paintbrush paint-roller ruler pencil-ruler scissors toolbox \
             bolt nut plug-zap cable construction brick-wall shovel axe flashlight cog pipette",
        ),
        (
            gettext("Finance"),
            "wallet piggy-bank banknote coins euro credit-card receipt landmark hand-coins \
             chart-line chart-pie trending-up calculator percent badge-euro scale \
             briefcase-business dollar-sign bitcoin vault",
        ),
        (
            gettext("Apps"),
            "app-window smartphone tablet laptop monitor terminal code bug database server cloud \
             wifi cpu hard-drive globe layout-grid puzzle bot git-branch qr-code router keyboard",
        ),
        (
            gettext("Work"),
            "briefcase calendar clipboard-list presentation mail phone users building-complex \
             target file-text folder archive handshake megaphone printer",
        ),
        (
            gettext("Study"),
            "book-open graduation-cap library school notebook-pen pencil languages brain \
             microscope flask-conical atom sigma",
        ),
        (
            gettext("Health"),
            "heart-pulse pill stethoscope hospital syringe activity dumbbell apple toothbrush \
             glasses bandage person-cycling",
        ),
        (
            gettext("Food"),
            "utensils chef-hat coffee pizza wine beer carrot cookie cake soup egg fish salad",
        ),
        (
            gettext("Travel"),
            "plane car train-front bus person-cycling ship map map-pin compass luggage tent \
             mountain hotel fuel",
        ),
        (
            gettext("Nature"),
            "leaf tree-pine flower sprout sun moon cloud-rain snowflake droplets flame paw-print \
             bird",
        ),
        (
            gettext("Leisure"),
            "eighth-notes film tv gamepad-2 camera headphones palette guitar ticket trophy \
             party-popper gift dice-5 book mic volleyball",
        ),
        (
            gettext("Signs"),
            "star heart bookmark flag bell lock shield eye tag hash check zap sparkles rocket \
             crown infinity",
        ),
    ]
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Glyph {
        pub path: RefCell<Option<gsk::Path>>,
        pub side: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Glyph {
        const NAME: &'static str = "ScribeVaultGlyph";
        type Type = super::Glyph;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for Glyph {}

    impl WidgetImpl for Glyph {
        fn measure(&self, _: gtk4::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (self.side.get(), self.side.get(), -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let Some(path) = &*self.path.borrow() else {
                return;
            };
            let (w, h) = (self.obj().width() as f32, self.obj().height() as f32);
            let side = w.min(h);
            snapshot.save();
            snapshot.translate(&graphene::Point::new((w - side) / 2.0, (h - side) / 2.0));
            snapshot.scale(side / 24.0, side / 24.0);
            let stroke = gsk::Stroke::new(2.0);
            stroke.set_line_cap(gsk::LineCap::Round);
            stroke.set_line_join(gsk::LineJoin::Round);
            snapshot.append_stroke(path, &stroke, &self.obj().color());
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    /// One of these icons, in the color of the text.
    pub struct Glyph(ObjectSubclass<imp::Glyph>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Glyph {
    pub fn new(name: &str, side: i32) -> Glyph {
        let glyph: Glyph = glib::Object::builder()
            .property("halign", gtk4::Align::Center)
            .property("valign", gtk4::Align::Center)
            .build();
        glyph.imp().side.set(side);
        glyph.show_icon(name);
        glyph
    }

    pub fn show_icon(&self, name: &str) {
        *self.imp().path.borrow_mut() = find(name).and_then(|i| gsk::Path::parse(i.path).ok());
        self.queue_draw();
    }
}

/// Look for an icon among all of them. `done` gets the name of the one chosen.
pub fn choose(parent: &impl IsA<gtk4::Widget>, done: impl Fn(&str) + 'static) {
    let names = gtk4::StringList::new(&[]);
    let show = {
        let names = names.clone();
        move |icons: &[&str]| names.splice(0, names.n_items(), icons)
    };

    let factory = gtk4::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk4::ListItem>() {
            item.set_child(Some(&Glyph::new("", 24)));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk4::ListItem>() else {
            return;
        };
        let name = item.item().and_downcast::<gtk4::StringObject>();
        let glyph = item.child().and_downcast::<Glyph>();
        if let (Some(name), Some(glyph)) = (name, glyph) {
            let name = name.string();
            glyph.show_icon(&name);
            glyph.set_tooltip_text(Some(&name.replace('-', " ")));
            item.set_accessible_label(&name.replace('-', " "));
        }
    });
    let grid = gtk4::GridView::builder()
        .model(&gtk4::NoSelection::new(Some(names.clone())))
        .factory(&factory)
        .single_click_activate(true)
        .min_columns(5)
        .max_columns(9)
        .css_classes(["vault-icon-grid"])
        .build();
    let nothing = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title(gettext("No Icons Found"))
        .css_classes(["compact"])
        .build();
    let stack = gtk4::Stack::builder().vexpand(true).build();
    stack.add_named(
        &gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&grid)
            .build(),
        Some("icons"),
    );
    stack.add_named(&nothing, Some("nothing"));

    let entry = gtk4::SearchEntry::builder()
        .placeholder_text(gettext("Search icons"))
        .build();
    let chips = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .max_children_per_line(7)
        .row_spacing(2)
        .column_spacing(2)
        .build();
    let mut first: Option<gtk4::ToggleButton> = None;
    let every: Vec<&'static str> = all().iter().map(|i| i.name).collect();
    let groups = std::iter::once((gettext("All"), every)).chain(
        subjects()
            .into_iter()
            .map(|(title, icons)| (title, icons.split_whitespace().collect())),
    );
    for (title, icons) in groups {
        let chip = gtk4::ToggleButton::builder()
            .label(&title)
            .css_classes(["flat", "vault-chip"])
            .build();
        match &first {
            Some(first) => chip.set_group(Some(first)),
            None => first = Some(chip.clone()),
        }
        chip.connect_toggled({
            let (show, entry, stack) = (show.clone(), entry.clone(), stack.clone());
            move |chip| {
                if chip.is_active() {
                    entry.set_text("");
                    show(&icons);
                    stack.set_visible_child_name("icons");
                }
            }
        });
        chips.append(&chip);
    }
    let first = first.expect("there is at least one group");
    first.set_active(true);

    // Looking for something looks everywhere, whatever the group was.
    entry.connect_search_changed({
        let stack = stack.clone();
        move |entry| {
            let text = entry.text();
            if text.trim().is_empty() {
                return;
            }
            if !first.is_active() {
                first.set_active(true);
                // That cleared the entry, which is what a press of it does.
                entry.set_text(&text);
                entry.set_position(-1);
            }
            let found: Vec<&str> = search(&text).iter().map(|i| i.name).collect();
            stack.set_visible_child_name(if found.is_empty() { "nothing" } else { "icons" });
            show(&found);
        }
    });
    entry.connect_stop_search({
        move |entry| {
            entry.set_text("");
        }
    });

    let body = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .margin_start(14)
        .margin_end(14)
        .margin_bottom(14)
        .build();
    body.append(&entry);
    body.append(&chips);
    body.append(&stack);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&body));
    let dialog = adw::Dialog::builder()
        .title(gettext("Choose an Icon"))
        .content_width(460)
        .content_height(560)
        .child(&view)
        .build();
    let done = Rc::new(done);
    grid.connect_activate({
        let dialog = dialog.downgrade();
        move |_, at| {
            let Some(name) = names.string(at) else { return };
            // Not from inside the press, as with any list of GTK.
            let (dialog, done) = (dialog.clone(), done.clone());
            glib::idle_add_local_once(move || {
                done(&name);
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            });
        }
    });
    dialog.set_focus(Some(&entry));
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_can_be_drawn_and_found() {
        assert!(all().len() > 2000);
        for icon in all() {
            let path = gsk::Path::parse(icon.path).expect(icon.name);
            let b = path.bounds().expect(icon.name);
            assert!(
                b.x() >= 0.0
                    && b.y() >= 0.0
                    && b.x() + b.width() <= 24.0
                    && b.y() + b.height() <= 24.0,
                "{} is out of its square: {b:?}",
                icon.name
            );
            assert!(super::super::valid_icon_name(icon.name), "{}", icon.name);
            assert_eq!(find(icon.name).map(|i| i.name), Some(icon.name));
        }
    }

    #[test]
    fn the_ones_offered_exist() {
        let of_subjects = subjects();
        let named = of_subjects.iter().flat_map(|(_, i)| i.split_whitespace());
        for name in AT_HAND.iter().copied().chain(named) {
            assert!(find(name).is_some(), "{name}");
        }
    }

    #[test]
    fn they_are_found_in_spanish_and_in_english() {
        let has = |query: &str, name: &str| {
            let found: Vec<_> = search(query).iter().map(|i| i.name).take(40).collect();
            assert!(found.contains(&name), "{query}: {found:?}");
        };
        has("house", "house");
        has("Casa", "house");
        has("finanzas", "wallet");
        has("bricolaje", "hammer");
        has("herramientas", "wrench");
        has("musica", "eighth-notes");
        has("hucha", "piggy-bank");
        has("bici", "person-cycling");
        assert!(search("zzzz").is_empty());
        let words: std::collections::HashSet<&str> = all()
            .iter()
            .flat_map(|i| i.words.split([',', ' ']).chain(i.name.split('-')))
            .collect();
        for (es, en) in spanish() {
            assert!(en.iter().any(|w| words.contains(w)), "{es} finds nothing");
        }
    }
}
