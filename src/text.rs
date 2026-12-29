//! Text shaping and rasterisation with cosmic-text (harfrust shaping,
//! fontdb, swash rasteriser). Greek is covered by the bundled Inter;
//! Arabic (RTL) falls back to the bundled Noto Sans Arabic through
//! cosmic-text's platform fallback lists. No system fonts are loaded, so
//! rendering is identical on Linux and Windows.
//!
//! This module is GL-free: it produces glyph layouts and alpha bitmaps,
//! `ui.rs` owns the glyph atlas texture.

use cosmic_text::{
    Align, Attrs, Buffer, CacheKey, Family, FontSystem, LayoutGlyph, Metrics, PlatformFallback,
    Shaping, SwashCache, Weight,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontWeight {
    Regular,
    Medium,
    SemiBold,
    Bold,
}

impl FontWeight {
    fn cosmic(self) -> Weight {
        match self {
            FontWeight::Regular => Weight::NORMAL,
            FontWeight::Medium => Weight::MEDIUM,
            FontWeight::SemiBold => Weight::SEMIBOLD,
            FontWeight::Bold => Weight::BOLD,
        }
    }
}

pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// (glyph, baseline y of its line) in layout units.
    pub glyphs: Vec<(LayoutGlyph, f32)>,
}

pub struct GlyphBitmap {
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    /// Single-channel alpha, row-major.
    pub alpha: Vec<u8>,
}

pub struct TextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
}

const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/NotoSansArabic-Regular.ttf"),
    include_bytes!("../assets/fonts/NotoSansArabic-Bold.ttf"),
];

impl TextEngine {
    pub fn new() -> Self {
        let mut db = fontdb::Database::new();
        for data in FONTS {
            db.load_font_data(data.to_vec());
        }
        db.set_sans_serif_family("Inter");
        let font_system =
            FontSystem::new_with_locale_and_db_and_fallback("en".into(), db, PlatformFallback);
        TextEngine {
            font_system,
            swash_cache: SwashCache::new(),
        }
    }

    /// Shape and lay out `text` at `size` layout units. `max_width` wraps
    /// (word wrap); `line_height` is a multiple of `size`.
    pub fn layout(
        &mut self,
        text: &str,
        size: f32,
        weight: FontWeight,
        max_width: Option<f32>,
        line_height: f32,
        align: Align,
    ) -> Layout {
        let metrics = Metrics::new(size, size * line_height);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_size(max_width, None);
        let attrs = Attrs::new()
            .family(Family::Name("Inter"))
            .weight(weight.cosmic());
        buffer.set_text(text, &attrs, Shaping::Advanced, Some(align));
        buffer.shape_until_scroll(&mut self.font_system, false);

        let mut width = 0.0f32;
        let mut glyphs = Vec::new();
        let mut lines = 0usize;
        for run in buffer.layout_runs() {
            lines += 1;
            for glyph in run.glyphs {
                width = width.max(glyph.x + glyph.w);
                glyphs.push((glyph.clone(), run.line_y));
            }
        }
        Layout {
            width,
            height: lines.max(1) as f32 * size * line_height,
            glyphs,
        }
    }

    pub fn measure(&mut self, text: &str, size: f32, weight: FontWeight) -> f32 {
        self.layout(text, size, weight, None, 1.0, Align::Left)
            .width
    }

    /// Rasterise one glyph (at the scale baked into its cache key).
    pub fn rasterize(&mut self, key: CacheKey) -> Option<GlyphBitmap> {
        let image = self.swash_cache.get_image(&mut self.font_system, key);
        let image = image.as_ref()?;
        let (w, h) = (image.placement.width, image.placement.height);
        if w == 0 || h == 0 {
            return None;
        }
        // Content::Mask is 1 byte/px; Color (emoji) is 4 — keep alpha only.
        let alpha = match image.content {
            cosmic_text::SwashContent::Mask => image.data.clone(),
            cosmic_text::SwashContent::Color => {
                image.data.chunks_exact(4).map(|px| px[3]).collect()
            }
            cosmic_text::SwashContent::SubpixelMask => image
                .data
                .chunks_exact(4)
                .map(|px| px[0].max(px[1]).max(px[2]))
                .collect(),
        };
        Some(GlyphBitmap {
            width: w,
            height: h,
            left: image.placement.left,
            top: image.placement.top,
            alpha,
        })
    }
}
