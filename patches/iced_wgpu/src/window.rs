//! Display rendering results on windows.
pub mod compositor;

pub use compositor::{Compositor, ordered_backend_candidates};
pub use wgpu::Surface;
