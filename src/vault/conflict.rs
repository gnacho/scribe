//! The "conflicted copy" files that the OpenCloud desktop client leaves behind.
//!
//! The application does not sync. A vault is a folder, and the client that
//! already syncs that folder does it better. What is left to do here is to
//! recognise the version that lost when a note was edited on two machines, so
//! that the panel can list it instead of letting it pass for one more note.

/// The mark the OpenCloud client puts in the name of the version that lost.
const CONFLICT_MARK: &str = " (conflicted copy ";

/// If `rel` (a note's path without extension, or a file name) is a conflicted
/// copy, the path of the note it is a copy of.
pub fn conflict_original(rel: &str) -> Option<String> {
    let start = rel.rfind(CONFLICT_MARK)?;
    let rest = &rel[start + CONFLICT_MARK.len()..];
    let close = rest.find(')')?;
    // What follows the mark is the extension, if any. Anything else means
    // the parenthesis belongs to a title that happens to say so.
    let tail = &rest[close + 1..];
    if !(tail.is_empty() || tail.starts_with('.')) || rel[..start].ends_with('/') || start == 0 {
        return None;
    }
    Some(format!("{}{}", &rel[..start], tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_copia_en_conflicto_del_cliente_se_reconoce() {
        assert_eq!(
            conflict_original("Trabajo/plan (conflicted copy 2027-01-01 101500).md").as_deref(),
            Some("Trabajo/plan.md")
        );
        // El índice guarda las notas sin extensión.
        assert_eq!(
            conflict_original("Trabajo/plan (conflicted copy 2027-01-01 101500)").as_deref(),
            Some("Trabajo/plan")
        );
        assert_eq!(conflict_original("Trabajo/plan"), None);
        // Un título que lo dice sin serlo.
        assert_eq!(conflict_original("Qué es (conflicted copy x) y más"), None);
    }
}
