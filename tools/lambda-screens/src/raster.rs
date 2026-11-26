//! A software rasteriser for egui's tessellated output: textured,
//! vertex-coloured triangles, blended with premultiplied alpha in gamma
//! space as egui's own renderers do. No GPU and no window.

use std::collections::HashMap;

use egui::epaint::{ClippedPrimitive, Primitive, Vertex};
use egui::{Color32, TextureId, TexturesDelta};

/// One texture: its size and premultiplied pixels.
struct Texture {
    size: [usize; 2],
    pixels: Vec<Color32>,
}

impl Texture {
    /// The bilinear sample at `uv` (0–1), as premultiplied gamma floats.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let [width, height] = self.size;
        #[allow(clippy::cast_precision_loss, reason = "texture sizes are small")]
        let (x, y) = (u * width as f32 - 0.5, v * height as f32 - 0.5);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let at = |dx: f32, dy: f32| {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "clamped to the texture"
            )]
            let (px, py) = (
                (x.floor() + dx).clamp(0.0, (width - 1) as f32) as usize,
                (y.floor() + dy).clamp(0.0, (height - 1) as f32) as usize,
            );
            self.pixels[py * width + px].to_array().map(f32::from)
        };
        let (tl, tr, bl, br) = (at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0), at(1.0, 1.0));
        std::array::from_fn(|i| {
            let top = tl[i] + (tr[i] - tl[i]) * fx;
            let bottom = bl[i] + (br[i] - bl[i]) * fx;
            (top + (bottom - top) * fy) / 255.0
        })
    }
}

/// The textures that egui uploaded so far.
#[derive(Default)]
pub struct Textures(HashMap<TextureId, Texture>);

impl Textures {
    /// Applies the uploads of a frame: whole images and patches.
    pub fn set(&mut self, delta: &TexturesDelta) {
        for (id, image) in &delta.set {
            let egui::ImageData::Color(patch) = &image.image;
            match image.pos {
                None => {
                    self.0.insert(
                        *id,
                        Texture {
                            size: patch.size,
                            pixels: patch.pixels.clone(),
                        },
                    );
                }
                Some([x0, y0]) => {
                    let Some(texture) = self.0.get_mut(id) else {
                        continue;
                    };
                    for row in 0..patch.size[1] {
                        let from = row * patch.size[0];
                        let to = (y0 + row) * texture.size[0] + x0;
                        texture.pixels[to..to + patch.size[0]]
                            .copy_from_slice(&patch.pixels[from..from + patch.size[0]]);
                    }
                }
            }
        }
    }

    /// Drops the textures that egui freed at the end of a frame.
    pub fn free(&mut self, delta: &TexturesDelta) {
        for id in &delta.free {
            self.0.remove(id);
        }
    }
}

/// An RGB picture, `width` × `height` pixels.
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Premultiplied gamma RGBA, 0–1; alpha ends at 1 over the opaque base.
    pixels: Vec<[f32; 4]>,
}

impl Picture {
    /// A black picture.
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![[0.0, 0.0, 0.0, 1.0]; width * height],
        }
    }

    /// Paints the primitives of a frame, at `ppp` pixels per point.
    pub fn paint(&mut self, primitives: &[ClippedPrimitive], textures: &Textures, ppp: f32) {
        for clipped in primitives {
            let Primitive::Mesh(mesh) = &clipped.primitive else {
                continue;
            };
            let Some(texture) = textures.0.get(&mesh.texture_id) else {
                continue;
            };
            let clip = clipped.clip_rect * ppp;
            for triangle in mesh.indices.chunks_exact(3) {
                let [a, b, c] = [0, 1, 2].map(|i| mesh.vertices[triangle[i] as usize]);
                self.triangle([a, b, c], texture, clip, ppp);
            }
        }
    }

    /// Fills one triangle: every pixel whose centre it holds, with the
    /// top-left rule on shared edges, so no pixel blends twice.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::similar_names,
        reason = "pixel coordinates, clamped to the picture"
    )]
    fn triangle(&mut self, vertices: [Vertex; 3], texture: &Texture, clip: egui::Rect, ppp: f32) {
        let mut v = vertices;
        let p = |v: &Vertex| (v.pos.x * ppp, v.pos.y * ppp);
        let edge = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
            (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
        };
        let mut area = edge(p(&v[0]), p(&v[1]), p(&v[2]));
        if area < 0.0 {
            v.swap(1, 2);
            area = -area;
        }
        if area <= f32::EPSILON {
            return;
        }
        let [p0, p1, p2] = [p(&v[0]), p(&v[1]), p(&v[2])];
        let left = p0.0.min(p1.0).min(p2.0).max(clip.min.x).max(0.0);
        let right = (p0.0.max(p1.0).max(p2.0).min(clip.max.x)).min(self.width as f32);
        let top = p0.1.min(p1.1).min(p2.1).max(clip.min.y).max(0.0);
        let bottom = (p0.1.max(p1.1).max(p2.1).min(clip.max.y)).min(self.height as f32);
        if left >= right || top >= bottom {
            return;
        }
        // With y down and a positive area, an edge is left when it goes
        // up, and top when it runs flat to the right.
        // Exact comparisons: a pixel centre on an edge is the case that
        // the rule decides.
        #[allow(clippy::float_cmp, reason = "exact edge tests")]
        let top_left = |a: (f32, f32), b: (f32, f32)| a.1 > b.1 || (a.1 == b.1 && b.0 > a.0);
        #[allow(clippy::float_cmp, reason = "exact edge tests")]
        let inside = |w: f32, a, b| w > 0.0 || (w == 0.0 && top_left(a, b));
        let colours = v.map(|v| v.color.to_array().map(|c| f32::from(c) / 255.0));
        for y in (top.floor() as usize)..(bottom.ceil() as usize).min(self.height) {
            let cy = y as f32 + 0.5;
            if cy < top || cy >= bottom {
                continue;
            }
            for x in (left.floor() as usize)..(right.ceil() as usize).min(self.width) {
                let point = (x as f32 + 0.5, cy);
                if point.0 < left || point.0 >= right {
                    continue;
                }
                let w0 = edge(p1, p2, point);
                let w1 = edge(p2, p0, point);
                let w2 = edge(p0, p1, point);
                if !(inside(w0, p1, p2) && inside(w1, p2, p0) && inside(w2, p0, p1)) {
                    continue;
                }
                let (b0, b1, b2) = (w0 / area, w1 / area, w2 / area);
                let u = b0 * v[0].uv.x + b1 * v[1].uv.x + b2 * v[2].uv.x;
                let t = b0 * v[0].uv.y + b1 * v[1].uv.y + b2 * v[2].uv.y;
                let texel = texture.sample(u, t);
                let src: [f32; 4] = std::array::from_fn(|i| {
                    (b0 * colours[0][i] + b1 * colours[1][i] + b2 * colours[2][i]) * texel[i]
                });
                let dst = &mut self.pixels[y * self.width + x];
                for i in 0..4 {
                    dst[i] = src[i] + dst[i] * (1.0 - src[3]);
                }
            }
        }
    }

    /// The picture as 8-bit RGB rows.
    pub fn rgb(&self) -> Vec<u8> {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0–255"
        )]
        let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        (self.pixels.iter())
            .flat_map(|pixel| [byte(pixel[0]), byte(pixel[1]), byte(pixel[2])])
            .collect()
    }
}
