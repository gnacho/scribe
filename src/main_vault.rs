//! Scribe Vault: the editor of Scribe with the vault around it.
//!
//! There is no second program here. The whole application is `main.rs`, and
//! this file only includes it so that cargo builds it twice, once per name:
//! `main.rs` reads `CARGO_BIN_NAME` and picks the application ID from it.
//! Two `[[bin]]` entries on the same path would do the same and leave a
//! warning in every build.
include!("main.rs");
