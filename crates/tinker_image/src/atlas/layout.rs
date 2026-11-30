//! Stable, unrotated shelf packing and page rasterization.

use std::cmp::Reverse;

use image::{Rgba, RgbaImage};
use tinker_core::{Ctx, Error};

use super::sprites::Sprite;
use super::{Input, MAX_PIXELS, Region};

const MAX_PAGES: usize = 256;

impl Input {
    pub(super) const fn border(&self) -> u32 {
        self.padding + self.extrude
    }

    pub(super) const fn side_limit(&self) -> u32 {
        // Mutant (`mutant_atlas_allows_oversize_pages`): use the hard limit for every request.
        if cfg!(mutant = "mutant_atlas_allows_oversize_pages") {
            return super::MAX_SIDE;
        }
        if self.power_of_two {
            1 << self.max_size.ilog2()
        } else {
            self.max_size
        }
    }
}

#[derive(Default)]
pub(super) struct LayoutPage {
    width: u32,
    height: u32,
    next_x: u32,
    shelf_y: u32,
    sprites: Vec<Placement>,
}

struct Placement {
    sprite: usize,
    x: u32,
    y: u32,
}

impl LayoutPage {
    fn place(&mut self, sprite: usize, width: u32, height: u32, limit: u32) -> bool {
        if self.next_x + width > limit {
            self.next_x = 0;
            self.shelf_y = self.height;
        }
        if self.shelf_y + height > limit {
            return false;
        }
        self.sprites.push(Placement {
            sprite,
            x: self.next_x,
            y: self.shelf_y,
        });
        self.next_x += width;
        self.width = self.width.max(self.next_x);
        self.height = self.height.max(self.shelf_y + height);
        true
    }

    pub(super) fn render(
        &self,
        ctx: &Ctx,
        input: &Input,
        sprites: &[Sprite],
        page: usize,
        regions: &mut Vec<Region>,
    ) -> Result<RgbaImage, Error> {
        let mut pixels = RgbaImage::new(self.width, self.height);
        let border = input.border();
        for placement in &self.sprites {
            ctx.execution().check()?;
            let sprite = &sprites[placement.sprite];
            let (width, height) = sprite.pixels.dimensions();
            // Mutant (`mutant_atlas_reports_extrusion_as_sprite`): include the copied gutter.
            let offset = if cfg!(mutant = "mutant_atlas_reports_extrusion_as_sprite") {
                input.padding
            } else {
                border
            };
            let x = placement.x + border;
            let y = placement.y + border;
            // Mutant (`mutant_atlas_extrudes_opaque_edges`): lose alpha in the edge copies.
            let opaque_edges = cfg!(mutant = "mutant_atlas_extrudes_opaque_edges");
            // Mutant (`mutant_atlas_fills_padding`): copy edge pixels over the transparent border.
            let extrude = if cfg!(mutant = "mutant_atlas_fills_padding") {
                border
            } else {
                input.extrude
            };
            for yy in (y - extrude)..(y + height + extrude) {
                for xx in (x - extrude)..(x + width + extrude) {
                    let sx = xx.saturating_sub(x).min(width - 1);
                    let sy = yy.saturating_sub(y).min(height - 1);
                    let mut pixel: Rgba<u8> = *sprite.pixels.get_pixel(sx, sy);
                    if opaque_edges && (xx < x || xx >= x + width || yy < y || yy >= y + height) {
                        pixel.0[3] = 255;
                    }
                    pixels.put_pixel(xx, yy, pixel);
                }
            }
            regions.push(Region {
                id: sprite.id.clone(),
                page,
                x: placement.x + offset,
                y: placement.y + offset,
                width,
                height,
            });
        }
        Ok(pixels)
    }
}

pub(super) fn pack(
    ctx: &Ctx,
    input: &Input,
    sprites: &mut [Sprite],
) -> Result<Vec<LayoutPage>, Error> {
    // Mutant (`mutant_atlas_keeps_input_order`): skip largest-first shelf ordering.
    if !cfg!(mutant = "mutant_atlas_keeps_input_order") {
        sprites.sort_unstable_by(|left, right| {
            Reverse((left.pixels.height(), left.pixels.width()))
                .cmp(&Reverse((right.pixels.height(), right.pixels.width())))
                .then_with(|| left.id.cmp(&right.id))
        });
    }

    let mut pages = Vec::new();
    let mut page = LayoutPage::default();
    let dimensions = input.side_limit();
    let extra = input.border() * 2;
    for (index, sprite) in sprites.iter().enumerate() {
        ctx.execution().check()?;
        let width = sprite.pixels.width() + extra;
        let height = sprite.pixels.height() + extra;
        if !page.place(index, width, height, dimensions) {
            pages.push(std::mem::take(&mut page));
            if pages.len() == MAX_PAGES {
                return Err(Error::Usage(format!("atlas exceeds {MAX_PAGES} pages")));
            }
            assert!(page.place(index, width, height, dimensions));
        }
    }
    pages.push(page);

    let mut pixels = 0;
    for page in &mut pages {
        // Mutant (`mutant_atlas_skips_power_of_two`): leave pages at their tight dimensions.
        if input.power_of_two && !cfg!(mutant = "mutant_atlas_skips_power_of_two") {
            page.width = page.width.next_power_of_two();
            page.height = page.height.next_power_of_two();
        }
        pixels += u64::from(page.width) * u64::from(page.height);
    }
    // Mutant (`mutant_atlas_unbounded_page_pixels`): allocate arbitrary combined page area.
    if !cfg!(mutant = "mutant_atlas_unbounded_page_pixels") && pixels > MAX_PIXELS {
        return Err(Error::Usage(
            "atlas pages exceed the combined 16 Mi-pixel limit".into(),
        ));
    }
    Ok(pages)
}
