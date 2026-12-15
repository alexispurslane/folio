//! Self-contained Substack integration: publication config (`0600` JSON), URL normalization,
//! inline LaTeX Unicode/code fallback conversion, ProseMirror `draft_body` driver, and one-shot
//! authenticated `127.0.0.1` browser-extension handoff bridge.

pub mod bridge;
pub mod extension;
pub mod inline_math;
pub mod prosemirror;
pub mod types;

pub use bridge::SubstackBridgeServer;
pub use extension::{
    MaterializedSubstackExtension, SUBSTACK_EXTENSION_DIR_NAME, SUBSTACK_EXTENSION_XPI_NAME,
    candidate_bundle_dirs_for_exe, is_mozilla_signed_xpi, materialize_substack_extension,
    resolve_bundled_extension_dir, resolve_bundled_extension_dir_with_policy,
};
pub use inline_math::{InlineMathFallback, convert_inline_math_for_substack};
pub use prosemirror::{
    SubstackBuildArgs, analyze_substack_conversions, build_substack_draft_payload,
    encode_substack_prosemirror, substack_blocks_requiring_rasterization,
};
pub use types::{
    DiscoveredSubstackPublication, RasterizedBlockImage, SUBSTACK_LATEX_MAX_CHARS,
    SUBSTACK_TARGET_PREFIX, SubstackAccountConfig, SubstackBridgeResult, SubstackConversionNotice,
    SubstackDraftPayload, SubstackImagePayload, SubstackPublication, SubstackPublishOutcome,
    is_substack_subdomain_host, normalize_substack_publication_url, parse_substack_target_id,
    substack_target_id,
};
