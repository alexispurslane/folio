//! Pure stateless screenplay interchange adapters for Fountain (`.fountain`) and
//! Final Draft XML (`.fdx`).

mod fdx;
mod fountain;

pub use fdx::{export_fdx, import_fdx};
pub use fountain::{export_fountain, import_fountain};
