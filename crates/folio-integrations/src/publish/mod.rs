//! Shared target-agnostic publishing intermediate representation (`CommonPublishDoc`)
//! extracted once from `folio_core::DocumentSnapshot` and consumed by all publishing drivers
//! (ATProto `standard.site` and Substack).

pub mod common_doc;
pub mod local_images;
pub mod types;

pub use common_doc::{extract_common_publish_doc, slugify_ascii};
pub use local_images::{
    LoadedLocalImage, LoadedLocalImageMap, load_local_image, load_unique_local_images,
    validate_image_bytes,
};
pub use types::{
    CommonBlock, CommonFacet, CommonListItem, CommonPublishDoc, FacetKind, FacetedText,
    ImageSource,
};
