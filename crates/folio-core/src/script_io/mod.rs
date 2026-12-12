//! Pure stateless screenplay interchange adapters for Fountain (`.fountain`),
//! Final Draft XML (`.fdx`), and Fade In / Open Screenplay Format (`.fadein`, `.osf`).

mod fadein;
mod fdx;
mod fountain;
mod xml;

pub use fadein::{import_fadein, import_osf_xml};
pub use fdx::{export_fdx, import_fdx};
pub use fountain::{export_fountain, import_fountain};
