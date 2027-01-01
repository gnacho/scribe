//! What a notebook or a vault is drawn with.
//!
//! The choices are the ones Folio offers, which is where the idea comes
//! from: an icon of the theme, the first letter of the name, its initials
//! (by words, by `camelCase` or by `snake_case`) or a picture of one's own.
//!
//! It is written in the same column of `folders.tsv` and `vaults.tsv` that
//! used to hold an icon name. What is not an icon name starts with `@`, which
//! no icon name does, so the files of before are read as they are.

use gtk4::prelude::*;
use std::path::{Path, PathBuf};

use super::valid_icon_name;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    /// An icon of the theme, which is what was offered before.
    Icon(String),
    /// One of `icons.rs`.
    Lucide(String),
    First,
    Initials,
    Camel,
    Snake,
    /// Name of a file in `.scribe-vault/icons` of the vault.
    Image(String),
}

impl Look {
    /// The file comes from inside the vault, so a value is taken only if it
    /// is one of these: a picture is a bare file name, never a path.
    pub fn parse(text: &str) -> Option<Look> {
        match text {
            "@first" => Some(Look::First),
            "@initials" => Some(Look::Initials),
            "@camel" => Some(Look::Camel),
            "@snake" => Some(Look::Snake),
            _ if text.starts_with("@lucide:") => {
                let name = &text["@lucide:".len()..];
                valid_icon_name(name).then(|| Look::Lucide(name.to_string()))
            }
            _ => match text.strip_prefix("@file:") {
                Some(name) if valid_icon_name(name) && !name.starts_with('.') => {
                    Some(Look::Image(name.to_string()))
                }
                Some(_) => None,
                None => valid_icon_name(text).then(|| Look::Icon(text.to_string())),
            },
        }
    }

    pub fn store(&self) -> String {
        match self {
            Look::Icon(name) => name.clone(),
            Look::Lucide(name) => format!("@lucide:{name}"),
            Look::First => "@first".to_string(),
            Look::Initials => "@initials".to_string(),
            Look::Camel => "@camel".to_string(),
            Look::Snake => "@snake".to_string(),
            Look::Image(name) => format!("@file:{name}"),
        }
    }

    /// The letters to draw, for the looks that are letters.
    pub fn letters(&self, name: &str) -> Option<String> {
        let first = |word: &str| word.chars().find(|c| c.is_alphanumeric());
        let found: String = match self {
            Look::Icon(_) | Look::Lucide(_) | Look::Image(_) => return None,
            Look::First => first(name).into_iter().collect(),
            Look::Initials => name.split_whitespace().filter_map(first).take(2).collect(),
            Look::Snake => name.split(['_', '-']).filter_map(first).take(2).collect(),
            Look::Camel => {
                let mut letters = name.chars().filter(|c| c.is_alphanumeric());
                let head = letters.next();
                head.into_iter()
                    .chain(letters.filter(|c| c.is_uppercase()))
                    .take(2)
                    .collect()
            }
        };
        Some(if found.is_empty() {
            "?".to_string()
        } else {
            found.to_uppercase()
        })
    }
}

pub fn images_dir(root: &Path) -> PathBuf {
    root.join(".scribe-vault").join("icons")
}

/// Side of the copy kept of a picture: twice the largest size it is drawn at.
const IMAGE_SIDE: i32 = 128;

/// Copy a picture into the vault, small, and return the look that shows it.
/// A copy, so that the icon is still there when the original is moved and on
/// the other machines this vault is opened from.
pub fn import_image(root: &Path, source: &Path) -> Result<Look, String> {
    use gtk4::gdk_pixbuf::Pixbuf;
    use std::hash::{Hash, Hasher};
    // The short side is the one that has to fit: what is left over of the
    // long one is cut off, half at each end, and the icon is a full square.
    let wide = Pixbuf::file_info(source).is_some_and(|(_, w, h)| w > h);
    let (w, h) = if wide {
        (-1, IMAGE_SIDE)
    } else {
        (IMAGE_SIDE, -1)
    };
    let whole =
        Pixbuf::from_file_at_scale(source, w, h, true).map_err(|e| e.message().to_string())?;
    let side = whole.width().min(whole.height());
    let picture = whole.new_subpixbuf(
        (whole.width() - side) / 2,
        (whole.height() - side) / 2,
        side,
        side,
    );
    let bytes = picture
        .save_to_bufferv("png", &[])
        .map_err(|e| e.message().to_string())?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    let name = format!("{:016x}.png", h.finish());
    let dir = images_dir(root);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(&name), &bytes).map_err(|e| e.to_string())?;
    Ok(Look::Image(name))
}

/// Draw a look in a rounded square of this side. `classes` carries the one
/// with the color, which is set apart because it changes with the vault.
pub fn badge(stored: &str, name: &str, root: &Path, side: i32, classes: &[&str]) -> gtk4::Widget {
    let holder = gtk4::Box::builder()
        .width_request(side)
        .height_request(side)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        // Said out loud: what is inside expands to be centered, and a box
        // takes that as its own wish unless it has one.
        .hexpand(false)
        .overflow(gtk4::Overflow::Hidden)
        .css_classes(vec!["vault-badge".to_string()])
        .build();
    let look = Look::parse(stored).unwrap_or(Look::Icon(super::FolderStyle::default().icon));
    let picture = match &look {
        Look::Image(file) => gtk4::gdk::Texture::from_filename(images_dir(root).join(file)).ok(),
        _ => None,
    };
    if let Some(picture) = picture {
        let image = gtk4::Image::from_paintable(Some(&picture));
        image.set_pixel_size(side);
        holder.append(&image);
        return holder.upcast();
    }
    for class in classes {
        holder.add_css_class(class);
    }
    let inside: gtk4::Widget = match look.letters(name) {
        Some(letters) => {
            let text = gtk4::Label::new(None);
            // In points and by hand: the size follows the square, which a
            // style sheet cannot do.
            let attrs = gtk4::pango::AttrList::new();
            let size = side as f64
                * if letters.chars().count() > 1 {
                    0.42
                } else {
                    0.54
                };
            attrs.insert(gtk4::pango::AttrSize::new_size_absolute(
                (size * gtk4::pango::SCALE as f64) as i32,
            ));
            text.set_attributes(Some(&attrs));
            text.set_label(&letters);
            text.upcast()
        }
        None => 'icon: {
            // One that is not known is drawn as a plain notebook too.
            if let Look::Lucide(icon) = &look {
                if super::icons::find(icon).is_some() {
                    let side = (side as f64 * 0.62) as i32;
                    break 'icon super::icons::Glyph::new(icon, side).upcast();
                }
            }
            // A picture that is gone is drawn as a plain notebook.
            let icon = match &look {
                Look::Icon(icon) => icon.clone(),
                _ => super::FolderStyle::default().icon,
            };
            let image = gtk4::Image::from_icon_name(&icon);
            image.set_pixel_size((side as f64 * 0.62) as i32);
            image.upcast()
        }
    };
    inside.set_hexpand(true);
    inside.set_halign(gtk4::Align::Center);
    holder.append(&inside);
    holder.upcast()
}

/// Black or white, whichever is read better over this color.
pub fn ink_on(color: &str) -> &'static str {
    let hex = color.trim_start_matches('#');
    let wide: String = if hex.len() == 3 {
        hex.chars().flat_map(|c| [c, c]).collect()
    } else {
        hex.to_string()
    };
    let part = |i: usize| {
        wide.get(i..i + 2)
            .and_then(|p| u8::from_str_radix(p, 16).ok())
            .unwrap_or(0) as f64
    };
    let light = 0.299 * part(0) + 0.587 * part(2) + 0.114 * part(4);
    if light > 150.0 {
        "rgba(0,0,0,0.78)"
    } else {
        "white"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lo_guardado_se_lee_igual_y_los_iconos_de_antes_valen() {
        for look in [
            Look::Icon("folder-symbolic".into()),
            Look::Lucide("piggy-bank".into()),
            Look::First,
            Look::Initials,
            Look::Camel,
            Look::Snake,
            Look::Image("00ff.png".into()),
        ] {
            assert_eq!(Look::parse(&look.store()), Some(look));
        }
    }

    #[test]
    fn una_imagen_no_puede_salir_de_su_carpeta() {
        for malo in [
            "@file:../../secreto.png",
            "@file:/etc/passwd",
            "@file:..",
            "@file:",
            "@otra",
            "@lucide:",
            "@lucide:../x",
            "",
        ] {
            assert_eq!(Look::parse(malo), None, "{malo:?}");
        }
    }

    #[test]
    fn las_letras_salen_del_nombre() {
        let l = |look: Look, name: &str| look.letters(name).unwrap();
        assert_eq!(l(Look::First, "viajes"), "V");
        assert_eq!(l(Look::First, "¿qué?"), "Q");
        assert_eq!(l(Look::Initials, "Mis notas de casa"), "MN");
        assert_eq!(l(Look::Camel, "misNotas"), "MN");
        assert_eq!(l(Look::Snake, "mis_notas"), "MN");
        assert_eq!(l(Look::Initials, "ñandú"), "Ñ");
        assert_eq!(l(Look::First, "..."), "?");
        assert_eq!(Look::Icon("x".into()).letters("viajes"), None);
    }

    #[test]
    fn la_tinta_se_lee_sobre_el_color() {
        assert_eq!(ink_on("#9141ac"), "white");
        assert_eq!(ink_on("#fff"), "rgba(0,0,0,0.78)");
        assert_ne!(ink_on("#e5a50a"), "white");
    }
}
