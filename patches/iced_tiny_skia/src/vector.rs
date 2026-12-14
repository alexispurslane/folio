use crate::core::svg::{Data, Handle};
use crate::core::{Color, Rectangle, Size};

use resvg::usvg;
use rustc_hash::FxHashMap;
use tiny_skia::Transform;

use std::cell::RefCell;
use std::fs;
use std::panic;
use std::sync::Arc;

const VECTOR_CACHE_TTL_FRAMES: u64 = 512;
const VECTOR_TREE_MAX_ENTRIES: usize = 256;
const VECTOR_RASTER_MAX_ENTRIES: usize = 512;

#[derive(Debug)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

impl Pipeline {
    pub fn new() -> Self {
        Self {
            cache: RefCell::new(Cache::default()),
        }
    }

    pub fn viewport_dimensions(&self, handle: &Handle) -> Size<u32> {
        self.cache
            .borrow_mut()
            .viewport_dimensions(handle)
            .unwrap_or(Size::new(0, 0))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        handle: &Handle,
        color: Option<Color>,
        bounds: Rectangle,
        opacity: f32,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        transform: Transform,
        clip_bounds: Rectangle,
        clip_mask: Option<&tiny_skia::Mask>,
    ) {
        let is_axis_aligned = transform.kx == 0.0
            && transform.ky == 0.0
            && transform.sx > 0.0
            && transform.sy > 0.0;
        let phys_w = (bounds.width * transform.sx.abs()) as u32;
        let phys_h = (bounds.height * transform.sy.abs()) as u32;
        let mut cache = self.cache.borrow_mut();
        let Some(image) = cache.draw(handle, color, Size::new(phys_w, phys_h)) else {
            return;
        };

        if is_axis_aligned {
            let phys_x = (bounds.x * transform.sx + transform.tx) as i32;
            let phys_y = (bounds.y * transform.sy + transform.ty) as i32;
            let dst_w = pixels.width() as i32;
            let dst_h = pixels.height() as i32;
            let cx0 = (clip_bounds.x.floor().max(0.0) as i32).min(dst_w);
            let cy0 = (clip_bounds.y.floor().max(0.0) as i32).min(dst_h);
            let cx1 = ((clip_bounds.x + clip_bounds.width).ceil().max(0.0) as i32).min(dst_w);
            let cy1 = ((clip_bounds.y + clip_bounds.height).ceil().max(0.0) as i32).min(dst_h);
            let dx0 = phys_x.max(cx0);
            let dy0 = phys_y.max(cy0);
            let dx1 = phys_x.saturating_add(image.width() as i32).min(cx1);
            let dy1 = phys_y.saturating_add(image.height() as i32).min(cy1);
            if dx0 >= dx1 || dy0 >= dy1 {
                return;
            }
            let op_u8 = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
            if op_u8 == 0 {
                return;
            }
            let src_u32: &[u32] = bytemuck::cast_slice(image.data());
            let dst_u32: &mut [u32] = bytemuck::cast_slice_mut(pixels.data_mut());
            let src_stride = image.width() as usize;
            let dst_stride = dst_w as usize;
            let sx0 = (dx0 - phys_x) as usize;
            let sy0 = (dy0 - phys_y) as usize;
            let copy_w = (dx1 - dx0) as usize;
            let copy_h = (dy1 - dy0) as usize;
            let dx0_u = dx0 as usize;
            let dy0_u = dy0 as usize;

            if op_u8 >= 255 {
                for row in 0..copy_h {
                    let s_off = (sy0 + row) * src_stride + sx0;
                    let d_off = (dy0_u + row) * dst_stride + dx0_u;
                    let src_row = &src_u32[s_off..s_off + copy_w];
                    let dst_row = &mut dst_u32[d_off..d_off + copy_w];
                    for (d, &s_px) in dst_row.iter_mut().zip(src_row.iter()) {
                        let sa = s_px >> 24;
                        if sa == 0 {
                            continue;
                        }
                        if sa == 255 {
                            *d = s_px;
                            continue;
                        }
                        let inv = 255 - sa;
                        let dst_v = *d;
                        let drb = dst_v & 0x00FF_00FF;
                        let dag = (dst_v >> 8) & 0x00FF_00FF;
                        let mut rb = drb * inv + 0x0080_0080;
                        rb = (rb + ((rb >> 8) & 0x00FF_00FF)) >> 8;
                        let mut ag = dag * inv + 0x0080_0080;
                        ag = (ag + ((ag >> 8) & 0x00FF_00FF)) >> 8;
                        let srb = s_px & 0x00FF_00FF;
                        let sag = (s_px >> 8) & 0x00FF_00FF;
                        *d = ((srb + rb) & 0x00FF_00FF) | (((sag + ag) & 0x00FF_00FF) << 8);
                    }
                }
            } else {
                for row in 0..copy_h {
                    let s_off = (sy0 + row) * src_stride + sx0;
                    let d_off = (dy0_u + row) * dst_stride + dx0_u;
                    let src_row = &src_u32[s_off..s_off + copy_w];
                    let dst_row = &mut dst_u32[d_off..d_off + copy_w];
                    for (d, &s_px) in dst_row.iter_mut().zip(src_row.iter()) {
                        let [sb, sg, sr, sa] = s_px.to_le_bytes();
                        let sa = crate::engine::div255(u32::from(sa) * op_u8);
                        if sa == 0 {
                            continue;
                        }
                        let sb = crate::engine::div255(u32::from(sb) * op_u8);
                        let sg = crate::engine::div255(u32::from(sg) * op_u8);
                        let sr = crate::engine::div255(u32::from(sr) * op_u8);
                        let inv = 255 - sa;
                        let [db, dg, dr, da] = d.to_le_bytes();
                        let ob = (sb + crate::engine::div255(u32::from(db) * inv)).min(255) as u8;
                        let og = (sg + crate::engine::div255(u32::from(dg) * inv)).min(255) as u8;
                        let or = (sr + crate::engine::div255(u32::from(dr) * inv)).min(255) as u8;
                        let oa = (sa + crate::engine::div255(u32::from(da) * inv)).min(255) as u8;
                        *d = u32::from_le_bytes([ob, og, or, oa]);
                    }
                }
            }
            return;
        }

        pixels.draw_pixmap(
            (bounds.x * transform.sx) as i32,
            (bounds.y * transform.sy) as i32,
            image,
            &tiny_skia::PixmapPaint {
                opacity,
                ..tiny_skia::PixmapPaint::default()
            },
            Transform::default(),
            clip_mask,
        );
    }

    pub fn trim_cache(&mut self) {
        self.cache.borrow_mut().trim();
    }
}

struct TreeEntry {
    tree: Option<resvg::usvg::Tree>,
    last_used_tick: u64,
}

#[derive(Debug)]
struct RasterEntry {
    pixmap: tiny_skia::Pixmap,
    last_used_tick: u64,
}

#[derive(Default)]
struct Cache {
    trees: FxHashMap<u64, TreeEntry>,
    rasters: FxHashMap<RasterKey, RasterEntry>,
    empty_fontdb: Option<Arc<usvg::fontdb::Database>>,
    fontdb: Option<Arc<usvg::fontdb::Database>>,
    frame_tick: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RasterKey {
    id: u64,
    color: Option<[u8; 4]>,
    size: Size<u32>,
}

fn svg_bytes_use_text(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return true;
    }

    bytes
        .windows(5)
        .any(|w| w.eq_ignore_ascii_case(b"<text") || w.eq_ignore_ascii_case(b":text"))
        || bytes
            .windows(6)
            .any(|w| w.eq_ignore_ascii_case(b"<tspan") || w.eq_ignore_ascii_case(b":tspan"))
}

impl Cache {
    fn fontdb_for(&mut self, needs_fonts: bool) -> Arc<usvg::fontdb::Database> {
        if needs_fonts {
            if self.fontdb.is_none() {
                let mut fontdb = usvg::fontdb::Database::new();
                fontdb.load_system_fonts();
                self.fontdb = Some(Arc::new(fontdb));
            }
            Arc::clone(self.fontdb.as_ref().expect("fontdb must be initialized"))
        } else {
            Arc::clone(
                self.empty_fontdb
                    .get_or_insert_with(|| Arc::new(usvg::fontdb::Database::new())),
            )
        }
    }

    fn load(&mut self, handle: &Handle) -> Option<&usvg::Tree> {
        let id = handle.id();
        let tick = self.frame_tick;

        if !self.trees.contains_key(&id) {
            let svg = match handle.data() {
                Data::Path(path) => fs::read(path).ok().and_then(|bytes| {
                    let options = usvg::Options {
                        fontdb: self.fontdb_for(svg_bytes_use_text(&bytes)),
                        ..usvg::Options::default()
                    };
                    usvg::Tree::from_data(&bytes, &options).ok()
                }),
                Data::Bytes(bytes) => {
                    let options = usvg::Options {
                        fontdb: self.fontdb_for(svg_bytes_use_text(bytes)),
                        ..usvg::Options::default()
                    };
                    usvg::Tree::from_data(bytes, &options).ok()
                }
            };

            let _ = self.trees.insert(
                id,
                TreeEntry {
                    tree: svg,
                    last_used_tick: tick,
                },
            );
        } else if let Some(entry) = self.trees.get_mut(&id) {
            entry.last_used_tick = tick;
        }

        self.trees.get(&id).and_then(|e| e.tree.as_ref())
    }

    fn viewport_dimensions(&mut self, handle: &Handle) -> Option<Size<u32>> {
        let tree = self.load(handle)?;
        let size = tree.size();

        Some(Size::new(size.width() as u32, size.height() as u32))
    }

    fn draw(
        &mut self,
        handle: &Handle,
        color: Option<Color>,
        size: Size<u32>,
    ) -> Option<tiny_skia::PixmapRef<'_>> {
        if size.width == 0 || size.height == 0 {
            return None;
        }

        let key = RasterKey {
            id: handle.id(),
            color: color.map(Color::into_rgba8),
            size,
        };
        let tick = self.frame_tick;

        #[allow(clippy::map_entry)]
        if !self.rasters.contains_key(&key) {
            let tree = self.load(handle)?;

            let mut image = tiny_skia::Pixmap::new(size.width, size.height)?;

            let tree_size = tree.size().to_int_size();

            let target_size = if size.width > size.height {
                tree_size.scale_to_width(size.width)
            } else {
                tree_size.scale_to_height(size.height)
            };

            let transform = if let Some(target_size) = target_size {
                let tree_size = tree_size.to_size();
                let target_size = target_size.to_size();

                tiny_skia::Transform::from_scale(
                    target_size.width() / tree_size.width(),
                    target_size.height() / tree_size.height(),
                )
            } else {
                tiny_skia::Transform::default()
            };

            // SVG rendering can panic on malformed or complex vectors.
            // We catch panics to prevent crashes and continue gracefully.
            let render = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                resvg::render(tree, transform, &mut image.as_mut());
            }));

            if let Err(error) = render {
                log::warn!("SVG rendering for {handle:?} panicked: {error:?}");
            }

            if let Some([r, g, b, _]) = key.color {
                // Apply color filter
                for pixel in
                    bytemuck::cast_slice_mut::<u8, u32>(image.data_mut())
                {
                    *pixel = bytemuck::cast(
                        tiny_skia::ColorU8::from_rgba(
                            b,
                            g,
                            r,
                            (*pixel >> 24) as u8,
                        )
                        .premultiply(),
                    );
                }
            } else {
                // Swap R and B channels for `softbuffer` presentation
                for pixel in
                    bytemuck::cast_slice_mut::<u8, u32>(image.data_mut())
                {
                    *pixel = *pixel & 0xFF00_FF00
                        | ((0x0000_00FF & *pixel) << 16)
                        | ((0x00FF_0000 & *pixel) >> 16);
                }
            }

            let _ = self.rasters.insert(
                key,
                RasterEntry {
                    pixmap: image,
                    last_used_tick: tick,
                },
            );
        } else if let Some(entry) = self.rasters.get_mut(&key) {
            entry.last_used_tick = tick;
        }

        self.rasters.get(&key).map(|e| e.pixmap.as_ref())
    }

    fn trim(&mut self) {
        self.frame_tick = self.frame_tick.wrapping_add(1);
        let now = self.frame_tick;

        self.trees
            .retain(|_, entry| now.wrapping_sub(entry.last_used_tick) <= VECTOR_CACHE_TTL_FRAMES);
        if self.trees.len() > VECTOR_TREE_MAX_ENTRIES {
            let mut ages: Vec<(u64, u64)> = self
                .trees
                .iter()
                .map(|(&id, e)| (id, e.last_used_tick))
                .collect();
            ages.sort_unstable_by_key(|&(_, tick)| tick);
            let drop_count = ages.len().saturating_sub(VECTOR_TREE_MAX_ENTRIES);
            for (id, _) in ages.into_iter().take(drop_count) {
                let _ = self.trees.remove(&id);
            }
        }

        self.rasters
            .retain(|_, entry| now.wrapping_sub(entry.last_used_tick) <= VECTOR_CACHE_TTL_FRAMES);
        if self.rasters.len() > VECTOR_RASTER_MAX_ENTRIES {
            let mut ages: Vec<(RasterKey, u64)> = self
                .rasters
                .iter()
                .map(|(&k, e)| (k, e.last_used_tick))
                .collect();
            ages.sort_unstable_by_key(|&(_, tick)| tick);
            let drop_count = ages.len().saturating_sub(VECTOR_RASTER_MAX_ENTRIES);
            for (k, _) in ages.into_iter().take(drop_count) {
                let _ = self.rasters.remove(&k);
            }
        }
    }
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("trees", &self.trees.len())
            .field("rasters", &self.rasters.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::svg_bytes_use_text;

    #[test]
    fn detects_plain_text_and_tspan_elements() {
        assert!(svg_bytes_use_text(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><text x=\"0\" y=\"10\">Hi</text></svg>"
        ));
        assert!(svg_bytes_use_text(
            b"<svg><TEXT x=\"0\" y=\"10\">Hi</TEXT></svg>"
        ));
        assert!(svg_bytes_use_text(
            b"<svg><tspan dx=\"2\">Sub</tspan></svg>"
        ));
    }

    #[test]
    fn detects_xml_namespaced_text_elements() {
        assert!(svg_bytes_use_text(
            b"<svg:svg xmlns:svg=\"http://www.w3.org/2000/svg\"><svg:text>Hi</svg:text></svg:svg>"
        ));
        assert!(svg_bytes_use_text(
            b"<s:svg xmlns:s=\"http://www.w3.org/2000/svg\"><s:tspan>Sub</s:tspan></s:svg>"
        ));
    }

    #[test]
    fn detects_gzipped_svgz_magic_bytes() {
        let svgz = [0x1f_u8, 0x8b, 0x08, 0x00, 0x00, 0x00];
        assert!(svg_bytes_use_text(&svgz));
    }

    #[test]
    fn ignores_pure_path_only_svg_icons() {
        let icon = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"M4 12h16\"/></svg>";
        assert!(!svg_bytes_use_text(icon));
        assert!(!svg_bytes_use_text(b""));
        assert!(!svg_bytes_use_text(&[0x1f]));
    }
}
