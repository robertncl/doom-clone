//! The 3D view and full-frame composition.
//!
//! A frame is built in two steps. First, one DDA ray per framebuffer column
//! finds that column's wall and records everything needed to draw it (extent,
//! texture and mip level, light). That table, the sprite list and the level's
//! lighting make up an immutable [`View`]. Second, the framebuffer is cut into
//! horizontal bands and each band is rendered from the view: its slice of the
//! wall columns, then floor/ceiling/sky rows (only the pixels walls left
//! uncovered), then the sprites clipped to the band. Bands share nothing
//! mutable, so they run on as many threads as the game is given, and every
//! pixel comes out the same whatever the thread count. The bands stop at the
//! HUD bar: it is opaque, so anything drawn under it would never be seen.
//!
//! The framebuffer is `scale` times the logical 640x400 in each direction.
//! The 3D view renders at full framebuffer resolution; the HUD is drawn in
//! logical pixels and scaled up by [`Game::put_pixel`] / [`Game::fill_rect`],
//! so it stays crisp pixel art at any size.

use crate::color::*;
use crate::constants::*;
use crate::game::Game;
use crate::lighting::*;
use crate::pool::Pool;
use crate::sprites::Item;
use crate::textures::*;
use crate::theme::FLAT_LAVA;
use std::sync::{Mutex, OnceLock};

/// Floor rows sample the lightmap every `SPAN` logical pixels and interpolate
/// light linearly in between (the floor position is linear along a row, so
/// this is close to exact and saves a bilinear lightmap fetch per pixel).
const SPAN: usize = 16;
const SPANS: usize = SCREEN_W / SPAN;
/// Ceiling light relative to the floor below it (256 = equal).
const CEIL_LIGHT: i32 = 218;
/// North/south-facing walls get this share of the light — a fixed "sun"
/// direction so corners read as corners.
const SIDE_LIGHT: i32 = 205;
/// Most samples a wall column takes across its footprint, as a power of
/// two (4). Past that ratio the mip level rises instead. 8 measured no
/// better against a supersampled reference and cost a quarter more wall
/// time with a wall close alongside.
const WALL_TAPS_LOG2: u32 = 2;
/// Logical rows per band, the unit of work threads pull.
const BAND_ROWS: usize = 16;
/// Most samples a floor or ceiling pixel takes into the distance, as a
/// power of two (4). Past that ratio the mip level rises instead.
const FLOOR_TAPS_LOG2: u32 = 2;

/// Parts of the view, for the benchmark's per-stage timing.
pub const STAGE_WALLS: u8 = 1;
pub const STAGE_FLATS: u8 = 2;
pub const STAGE_SPRITES: u8 = 4;
pub const STAGE_ALL: u8 = 7;

/// One framebuffer column's wall, resolved once per frame.
#[derive(Clone, Copy)]
pub struct WallCol {
    /// First and last framebuffer rows of the band (inclusive, clipped).
    pub(crate) top: i32,
    pub(crate) bot: i32,
    pub(crate) tex: &'static [u32],
    pub(crate) bits: u32,
    pub(crate) x0: usize,
    pub(crate) x1: usize,
    pub(crate) wu: u32,
    /// Seen at a glancing angle, a column samples `1 << taps_log2` points
    /// spread across its footprint: the first at U `u_fp`, then every
    /// `du_fp` (fixed point, half-texel centred). With one tap, `x0`, `x1`
    /// and `wu` above are that tap.
    pub(crate) taps_log2: u32,
    pub(crate) u_fp: i64,
    pub(crate) du_fp: i64,
    /// Texture V at row `top` and its step per row, fixed point.
    pub(crate) v_top: i64,
    pub(crate) dv: i64,
    pub(crate) lit: Lit,
    /// The rows the wall's top and bottom only partly cover.
    pub(crate) edges: [Edge; 2],
}

/// A row a wall end cuts through: the wall covers `cov`/256 of it, and its
/// texture V there is `v`. `cov` 0 means there is no such row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub(crate) row: i32,
    pub(crate) cov: u32,
    pub(crate) v: i64,
}

impl Edge {
    pub const NONE: Edge = Edge { row: 0, cov: 0, v: 0 };
}

impl WallCol {
    pub const EMPTY: WallCol =
        WallCol { top: 0, bot: -1, tex: &[], bits: 0, x0: 0, x1: 0, wu: 0, taps_log2: 0, u_fp: 0, du_fp: 0, v_top: 0, dv: 0, lit: Lit { k: [0; 3], ke: 0, add: [0; 3] }, edges: [Edge::NONE; 2] };

    /// Texel row `tv` filtered across this column: the horizontal half of a
    /// bilinear fetch, averaged over the column's taps. Unscaled, for
    /// [`vblend`].
    #[inline(always)]
    pub(crate) fn texel_row(&self, tv: i64) -> [u32; 4] {
        // Indices are masked by the slice length so the compiler can drop
        // its bounds checks; they are in range anyway.
        let (m, mask) = (self.tex.len().wrapping_sub(1), (1i64 << self.bits) - 1);
        let r = ((tv & mask) as usize) << self.bits;
        if self.taps_log2 == 0 {
            let (x0, x1) = (self.x0 & mask as usize, self.x1 & mask as usize);
            return hblend(self.tex[(r + x0) & m], self.tex[(r + x1) & m], self.wu);
        }
        let mut sum = [0u32; 4];
        let mut u = self.u_fp;
        for _ in 0..1u32 << self.taps_log2 {
            let tu = u >> FP_BITS;
            let wu = ((u >> (FP_BITS - 8)) & 0xFF) as u32;
            let t = hblend(self.tex[(r + (tu & mask) as usize) & m], self.tex[(r + ((tu + 1) & mask) as usize) & m], wu);
            for c in 0..4 {
                sum[c] += t[c];
            }
            u += self.du_fp;
        }
        sum.map(|s| s >> self.taps_log2)
    }

    /// The filtered texel at fixed-point V `v`, each channel 0..=255.
    pub(crate) fn sample(&self, v: i64) -> [u32; 4] {
        let wv = ((v >> (FP_BITS - 8)) & 0xFF) as u32;
        vblend(self.texel_row(v >> FP_BITS), self.texel_row((v >> FP_BITS) + 1), wv)
    }

    /// Paint rows `a..=b` of this column into column `x` of `band` (rows
    /// from `y0`, `w` pixels wide). Equal, pixel for pixel, to
    /// [`WallCol::sample`] + [`shade4`] at each row, just cheaper.
    #[inline(always)]
    pub(crate) fn draw(&self, band: &mut [u32], w: usize, x: usize, y0: usize, a: i32, b: i32) {
        let c = self;
        let mut v = c.v_top + (a - c.top) as i64 * c.dv;
        let mut idx = (a as usize - y0) * w + x;
        // U is fixed down the column, so each texel row is filtered once
        // and reused for every pixel until V moves on to the next row. Up
        // close that is many pixels per row.
        let row = |tv: i64| c.texel_row(tv);
        let mut cur = v >> FP_BITS;
        let (mut r0, mut r1) = (row(cur), row(cur + 1));
        for _ in a..=b {
            let tv = v >> FP_BITS;
            if tv != cur {
                r0 = if tv == cur + 1 { r1 } else { row(tv) };
                r1 = row(tv + 1);
                cur = tv;
            }
            let wv = ((v >> (FP_BITS - 8)) & 0xFF) as u32;
            band[idx] = shade4(vblend(r0, r1, wv), &c.lit);
            v += c.dv;
            idx += w;
        }
    }
}

/// Everything a band needs to render, fixed for the frame.
pub struct View<'a> {
    pub w: usize,
    pub h: usize,
    pub scale: usize,
    cols: &'a [WallCol],
    /// Wall extents per column, kept apart from `cols` so the flat pass's
    /// visibility test reads a compact array.
    pub top: &'a [i32],
    pub bot: &'a [i32],
    pub depth: &'a [f64],
    env: &'a Environment,
    /// Texture per map cell (plus "outside") at each mip level.
    floor_tex: Vec<[&'static [u32]; OUTSIDE + 1]>,
    ceil_tex: Vec<[&'static [u32]; OUTSIDE + 1]>,
    sky: Option<&'static SkyTex>,
    /// Sky texel pair and blend weight per column.
    sky_cols: Vec<(usize, usize, u32)>,
    /// Per light span (`SPAN` logical pixels): the (lowest, highest) wall
    /// bottom and the (highest, lowest) wall top over its columns, so a
    /// floor or ceiling row can tell at once that a span is all wall or all
    /// open.
    span_bot: [(i32, i32); SPANS],
    span_top: [(i32, i32); SPANS],
    /// How far the lava has flowed, in cells, or `None` on a level without any.
    lava: Option<(f64, f64)>,
    px: f64,
    py: f64,
    /// Ray through the middle of column 0, and the span across all `w`.
    ray_left_x: f64,
    ray_left_y: f64,
    span_x: f64,
    span_y: f64,
    pub items: &'a [Item],
}

/// Mip level whose texels are about `step` base texels wide.
pub(crate) fn mip_for(step: f64) -> usize {
    if step <= 1.0 {
        0
    } else {
        (step.log2() as usize).min(TEX_MIPS - 1)
    }
}

/// Mip level and tap count for a surface whose pixel spans `step` texels
/// one way and `spread` texels the other. The level is picked by `step`;
/// `spread` gets `1 << taps_log2` taps, one per two texels at that level,
/// which is the density `mip_for` allows. Past `max_taps_log2` the level
/// rises instead, so each tap still covers at most two texels.
pub(crate) fn aniso_filter(step: f64, spread: f64, max_taps_log2: u32) -> (usize, u32) {
    let level = mip_for(step);
    let at_level = spread / (1u32 << level) as f64;
    let taps_log2 = if at_level > 2.0 { (at_level / 2.0).log2().ceil() as u32 } else { 0 };
    if taps_log2 > max_taps_log2 {
        (mip_for(spread / (1u32 << max_taps_log2) as f64).max(level), max_taps_log2)
    } else {
        (level, taps_log2)
    }
}

/// How far lava has crept at time `t`, in cells (and so in whole textures,
/// which makes 0 and 1 the same place). A slow flow that wanders from side to
/// side, so it doesn't look like a conveyor belt.
pub(crate) fn lava_drift(t: f64) -> (f64, f64) {
    ((t * 0.035 + 0.06 * (t * 0.31).sin()).rem_euclid(1.0), (t * 0.021 + 0.05 * (t * 0.43).cos()).rem_euclid(1.0))
}

/// Angle of each column's ray relative to the view direction, for a
/// framebuffer `w` columns wide. Constant per width, so the sky's per-column
/// lookup needs no trig per frame.
fn column_angles(w: usize) -> &'static [f64] {
    static ANGLES: [OnceLock<Vec<f64>>; MAX_SCALE + 1] = [const { OnceLock::new() }; MAX_SCALE + 1];
    ANGLES[(w / SCREEN_W).min(MAX_SCALE)].get_or_init(|| {
        let plane_half = (FOV / 2.0).tan();
        (0..w).map(|x| (((2 * x + 1) as f64 / w as f64 - 1.0) * plane_half).atan()).collect()
    })
}

/// One floor or ceiling pixel, as the values that change by a fixed step from
/// each pixel to the next: its texture position, the offset between its taps,
/// and its light (with 8 fractional bits).
#[derive(Clone, Copy)]
struct FlatPx {
    u: i64,
    v: i64,
    qu: i64,
    qv: i64,
    light: [i32; 3],
}

impl FlatPx {
    /// Move on to the next pixel.
    #[inline(always)]
    fn advance(&mut self, step: &FlatPx) {
        self.u += step.u;
        self.v += step.v;
        self.qu += step.qu;
        self.qv += step.qv;
        for c in 0..3 {
            self.light[c] += step.light[c];
        }
    }

    /// The pixel's colour: `1 << taps_log2` samples of `tex` spread over its
    /// depth, lit. `base` carries the row's fog and glow.
    #[inline(always)]
    fn paint(&self, tex: &[u32], bits: u32, taps_log2: u32, base: &Lit) -> u32 {
        let lit = Lit { k: self.light.map(|c| (c >> 8) as u32), ke: base.ke, add: base.add };
        let mut sum = [0u32; 4];
        let n = 1i64 << taps_log2;
        let mut k = 1 - n;
        while k < n {
            let t = fetch_bilinear(tex, bits, self.u + k * self.qu, self.v + k * self.qv);
            for c in 0..4 {
                sum[c] += t[c];
            }
            k += 2;
        }
        shade4(sum.map(|c| c >> taps_log2), &lit)
    }

    /// Paint all of `row`, whose every pixel shows `tex`.
    #[inline(always)]
    fn paint_run(mut self, step: &FlatPx, row: &mut [u32], tex: &[u32], bits: u32, taps_log2: u32, base: &Lit) {
        for px in row {
            *px = self.paint(tex, bits, taps_log2, base);
            self.advance(step);
        }
    }
}

impl View<'_> {
    /// Render rows `y0..` of the frame into `band` (whole rows).
    fn render_band(&self, band: &mut [u32], y0: usize, stages: u8) {
        let w = self.w;
        let y1 = y0 + band.len() / w;
        if stages & STAGE_WALLS != 0 {
            for (x, c) in self.cols.iter().enumerate() {
                let c = *c; // by value: the loop below keeps it in registers
                let a = c.top.max(y0 as i32);
                let b = c.bot.min(y1 as i32 - 1);
                if a > b {
                    continue;
                }
                c.draw(band, w, x, y0, a, b);
            }
        }
        if stages & STAGE_FLATS != 0 {
            for (i, row) in band.chunks_mut(w).enumerate() {
                self.flat_row(y0 + i, row);
            }
        }
        if stages & STAGE_WALLS != 0 {
            // Wall ends, blended over the floor/ceiling already there.
            for (x, c) in self.cols.iter().enumerate() {
                for e in &c.edges {
                    if e.cov > 0 && (y0 as i32..y1 as i32).contains(&e.row) {
                        let idx = (e.row as usize - y0) * w + x;
                        let wall = shade4(c.sample(e.v), &c.lit);
                        band[idx] = lerp_rgb(band[idx], wall, e.cov);
                    }
                }
            }
        }
        if stages & STAGE_SPRITES != 0 {
            for item in self.items {
                item.draw(self, band, y0 as i32, y1 as i32);
            }
        }
    }

    /// One row of floor, ceiling or sky: every pixel in it that no wall
    /// covers. The camera distance is constant along a row, so the texture
    /// coordinate steps linearly and fog and mip level are one value each.
    fn flat_row(&self, y: usize, out: &mut [u32]) {
        let (w, h) = (self.w, self.h);
        let half = h / 2;
        let yi = y as i32;
        let is_floor = y > half;
        // Rows below the horizon are floor; rows above mirror them as ceiling.
        let d_rows = if is_floor {
            y - half
        } else if y + 1 < half {
            h - 1 - y - half
        } else {
            // The two rows on the horizon. A wall always spans them unless a
            // ray left the map; plug any such gap with fog.
            let fog = (self.env.fog[0] << 16) | (self.env.fog[1] << 8) | self.env.fog[2];
            for (x, px) in out.iter_mut().enumerate() {
                if yi < self.top[x] || yi > self.bot[x] {
                    *px = fog;
                }
            }
            return;
        };

        if let (false, Some(sk)) = (is_floor, self.sky) {
            // Sky: fixed to the view direction, blended between its rows.
            let fy = ((y as f64 + 0.5) * SKY_H as f64 / half as f64 - 0.5).clamp(0.0, (SKY_H - 1) as f64);
            let r0 = fy as usize;
            let r1 = (r0 + 1).min(SKY_H - 1);
            let wv = ((fy - r0 as f64) * 256.0) as u32;
            let (row0, row1) = (r0 * SKY_W, r1 * SKY_W);
            for (x, px) in out.iter_mut().enumerate() {
                if yi < self.top[x] {
                    let (u0, u1, wu) = self.sky_cols[x];
                    *px = lerp_rgb(lerp_rgb(sk[row0 + u0], sk[row0 + u1], wu), lerp_rgb(sk[row1 + u0], sk[row1 + u1], wu), wv);
                }
            }
            return;
        }

        let half_h = h as f64 / 2.0;
        // Distance at the middle of the pixel row, half a row further from
        // the horizon than its near edge.
        let d = d_rows as f64 + 0.5;
        let row_dist = half_h / d;
        let wx0 = self.px + row_dist * self.ray_left_x;
        let wy0 = self.py + row_dist * self.ray_left_y;
        let dwx = row_dist * self.span_x / w as f64;
        let dwy = row_dist * self.span_y / w as f64;

        // Texels per pixel along the row and across it (into the distance).
        // The floor is always seen at a slant, so across is the larger; far
        // off it is many times larger. Rather than a mip coarse enough for
        // across (a smear) or fine enough for along (shimmer), pick the
        // level by along and take up to `FLOOR_TAPS` samples spread across
        // the pixel's depth, one per two texels as `mip_for` allows along.
        let along = dwx.hypot(dwy) * TEX_SIZE as f64;
        let depth_step = half_h / (d * d - 0.25); // row_dist over one pixel row
        let across = TEX_SIZE as f64 * depth_step;
        let (level, taps_log2) = aniso_filter(along, across, FLOOR_TAPS_LOG2);
        let bits = MipTex::bits(level);
        let ts = (1u64 << bits) as f64 * FP_ONE as f64;
        let mut fu = ((wx0 * (1u64 << bits) as f64 - 0.5) * FP_ONE as f64) as i64;
        let mut fv = ((wy0 * (1u64 << bits) as f64 - 0.5) * FP_ONE as f64) as i64;
        let du = (dwx * ts) as i64;
        let dv = (dwy * ts) as i64;
        // Taps sit at the middles of equal shares of the pixel's depth, at
        // odd multiples of `q` either side of the centre. `q` is a fraction
        // of the ray direction, so it too steps linearly along the row.
        let q = depth_step / (2 << taps_log2) as f64;
        let mut qu = (q * self.ray_left_x * ts) as i64;
        let mut qv = (q * self.ray_left_y * ts) as i64;
        let dqu = (q * self.span_x / w as f64 * ts) as i64;
        let dqv = (q * self.span_y / w as f64 * ts) as i64;
        let texes = if is_floor { &self.floor_tex[level] } else { &self.ceil_tex[level] };

        // Lava cells show their texture shifted by how far it has flowed.
        let flow = self.lava.filter(|_| is_floor).map(|(x, y)| ((x * ts) as i64, (y * ts) as i64));
        let flowed = |p: FlatPx, cell: usize| match flow {
            Some((u, v)) if self.env.floor_flat[cell] == FLAT_LAVA as u8 => FlatPx { u: p.u + u, v: p.v + v, ..p },
            _ => p,
        };

        let vis = self.env.fog_vis(row_dist);
        let glow = if is_floor { self.env.flicker[LAYER_LAVA] } else { 1.0 };
        let base = self.env.lit([0; 3], vis, glow);
        let lmul = if is_floor { 256 } else { CEIL_LIGHT };
        let extent = if is_floor { self.bot } else { self.top };

        // Light at span boundaries, fetched only for spans with something
        // visible: near the horizon most of a row is wall.
        let span = SPAN * self.scale;
        let mut edge = [[0i32; 3]; SPANS + 1];
        let mut have = [false; SPANS + 1];
        for s in 0..SPANS {
            let xs = s * span;
            let covered = |x: usize| if is_floor { yi <= extent[x] } else { yi >= extent[x] };
            // The span's wall extents say at once whether this row is all
            // wall here, all open, or a mix that needs a test per pixel.
            let (near, far) = if is_floor { self.span_bot[s] } else { self.span_top[s] };
            let (all_wall, all_open) = if is_floor { (yi <= near, yi > far) } else { (yi >= near, yi < far) };
            if all_wall {
                fu += du * span as i64;
                fv += dv * span as i64;
                qu += dqu * span as i64;
                qv += dqv * span as i64;
                continue;
            }
            for e in [s, s + 1] {
                if !have[e] {
                    let xe = (e * span) as f64;
                    let l = self.env.light_at(wx0 + dwx * xe, wy0 + dwy * xe);
                    edge[e] = l.map(|c| (((c.max(0) * vis as i32) >> 8) * lmul) >> 8);
                    have[e] = true;
                }
            }
            // Light interpolation in 8 extra fractional bits.
            let step = FlatPx { u: du, v: dv, qu: dqu, qv: dqv, light: std::array::from_fn(|c| ((edge[s + 1][c] - edge[s][c]) << 8) / span as i32) };
            let mut p = FlatPx { u: fu, v: fv, qu, qv, light: edge[s].map(|c| c << 8) };
            fu += du * span as i64;
            fv += dv * span as i64;
            qu += dqu * span as i64;
            qv += dqv * span as i64;
            // The floor position moves in a straight line, so if the span
            // starts and ends in one map cell it never leaves it, and one
            // texture does for all of it. Close up, nearly every span is
            // like that, and most have no wall in them either. (Outside is
            // not one cell: between two points there a line can cut across a
            // corner of the map.)
            let cell = |u: i64, v: i64| {
                let (cx, cy) = ((u >> FP_BITS) >> bits, (v >> FP_BITS) >> bits);
                if (cx as u64) < MAP_W as u64 && (cy as u64) < MAP_H as u64 {
                    cy as usize * MAP_W + cx as usize
                } else {
                    OUTSIDE
                }
            };
            let first = cell(p.u, p.v);
            let one_cell = first != OUTSIDE && first == cell(fu - du, fv - dv);
            let row = &mut out[xs..xs + span];
            if one_cell && all_open {
                // Naming the counts gets each its own loop, compiled for just
                // that many taps, which is most of what this path saves.
                let tex = texes[first];
                let p = flowed(p, first);
                match taps_log2 {
                    0 => p.paint_run(&step, row, tex, bits, 0, &base),
                    1 => p.paint_run(&step, row, tex, bits, 1, &base),
                    2 => p.paint_run(&step, row, tex, bits, 2, &base),
                    n => p.paint_run(&step, row, tex, bits, n, &base),
                }
            } else {
                for (i, px) in row.iter_mut().enumerate() {
                    if all_open || !covered(xs + i) {
                        let c = cell(p.u, p.v);
                        *px = flowed(p, c).paint(texes[c], bits, taps_log2, &base);
                    }
                    p.advance(&step);
                }
            }
        }
    }
}

impl Environment {
    /// How much of a surface `d` units away shows through the fog, 0..=256.
    #[inline]
    pub fn fog_vis(&self, d: f64) -> u32 {
        ((-self.fog_density * d.max(0.0)).exp() * 256.0) as u32
    }

    /// Shading recipe for a surface with lightmap value `light`, fog
    /// visibility `vis` and glow multiplier `glow` (the flicker of whatever
    /// light the surface belongs to).
    #[inline]
    pub fn lit(&self, light: [i32; 3], vis: u32, glow: f64) -> Lit {
        Lit {
            k: light.map(|l| (l.max(0) as u32 * vis) >> 8),
            ke: (vis as f64 * glow) as u32,
            add: self.fog.map(|f| (f * (256 - vis)) >> 8),
        }
    }
}

impl Game {
    /// Set a logical pixel: a `scale`-sized block of the framebuffer.
    #[inline]
    pub fn put_pixel(&mut self, x: i32, y: i32, c: u32) {
        if (x as u32) < SCREEN_W as u32 && (y as u32) < SCREEN_H as u32 {
            let s = self.scale;
            let (x, y) = (x as usize * s, y as usize * s);
            for row in y..y + s {
                let i = row * self.fb_w + x;
                self.pixels[i..i + s].fill(c);
            }
        }
    }

    /// Fill a rectangle given in logical pixels, clipped to the screen.
    pub fn fill_rect(&mut self, x0: i32, y0: i32, w: i32, h: i32, c: u32) {
        let s = self.scale;
        let x1 = (x0 + w).min(SCREEN_W as i32);
        let y1 = (y0 + h).min(SCREEN_H as i32);
        let (x0, y0) = (x0.max(0), y0.max(0));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let (xa, xb) = (x0 as usize * s, x1 as usize * s);
        for y in y0 as usize * s..y1 as usize * s {
            let row = y * self.fb_w;
            self.pixels[row + xa..row + xb].fill(c);
        }
    }

    /// How much of a surface `d` units away shows through the fog, 0..=256.
    pub fn fog_visibility(&self, d: f64) -> u32 {
        self.env.fog_vis(d)
    }

    /// Cast one framebuffer column: DDA to the first wall, then record its
    /// depth, extent, texture and light for the band renderer. The ray basis
    /// (`dir_*`, `plane_*`) is constant per frame, so it's computed once and
    /// passed in rather than recomputing trig for every column.
    pub fn cast_column(&mut self, col: usize, dir_x: f64, dir_y: f64, plane_x: f64, plane_y: f64) {
        let (w, h) = (self.fb_w, self.fb_h as i32);
        // Through the middle of the column, like the floor, sky and sprites.
        let camera_x = (2 * col + 1) as f64 / w as f64 - 1.0;
        let ray_dir_x = dir_x + plane_x * camera_x;
        let ray_dir_y = dir_y + plane_y * camera_x;

        let mut map_x = self.player.x as i32;
        let mut map_y = self.player.y as i32;

        let delta_x = if ray_dir_x == 0.0 { 1e30 } else { (1.0 / ray_dir_x).abs() };
        let delta_y = if ray_dir_y == 0.0 { 1e30 } else { (1.0 / ray_dir_y).abs() };

        let (step_x, mut side_x) = if ray_dir_x < 0.0 {
            (-1, (self.player.x - map_x as f64) * delta_x)
        } else {
            (1, (map_x as f64 + 1.0 - self.player.x) * delta_x)
        };
        let (step_y, mut side_y) = if ray_dir_y < 0.0 {
            (-1, (self.player.y - map_y as f64) * delta_y)
        } else {
            (1, (map_y as f64 + 1.0 - self.player.y) * delta_y)
        };

        let mut side = 0;
        let mut wall_type = WALL_STONE;
        for _ in 0..128 {
            if side_x < side_y {
                side_x += delta_x;
                map_x += step_x;
                side = 0;
            } else {
                side_y += delta_y;
                map_y += step_y;
                side = 1;
            }
            let t = self.map_wall_type(map_x, map_y);
            if t != WALL_NONE {
                wall_type = t;
                break;
            }
        }

        let perp_dist = if side == 0 { side_x - delta_x } else { side_y - delta_y }.max(0.0001);
        self.depth[col] = perp_dist;

        // The wall spans `top_f..bot_f` exactly (the eye is at mid-height).
        // Rows it covers whole belong to the wall pass; the row each end
        // cuts through is left to the floor/ceiling pass, and the wall's
        // share of it is blended over that afterwards. Keeping the extent
        // in floats (not a whole-pixel height) stops edges and texture from
        // stepping a pixel at a time as the player moves.
        let wall_h = h as f64 / perp_dist;
        let top_f = h as f64 / 2.0 - wall_h / 2.0;
        let bot_f = h as f64 / 2.0 + wall_h / 2.0;
        let full_top = (top_f.ceil() as i32).max(0);
        let full_bot = (bot_f.floor() as i32 - 1).min(h - 1);
        self.wall_top[col] = full_top;
        self.wall_bot[col] = full_bot;

        // Where along the face the ray hit (texture U), a point just in front
        // of the face for the light lookup, and how fast U moves per column.
        let hit_x = self.player.x + perp_dist * ray_dir_x;
        let hit_y = self.player.y + perp_dist * ray_dir_y;
        let cross = plane_y * ray_dir_x - plane_x * ray_dir_y;
        let (face, wall_u, lx, ly, u_per_col) = if side == 0 {
            let face = if step_x > 0 { FACE_NEG_X } else { FACE_POS_X };
            let lx = map_x as f64 + if step_x > 0 { -0.02 } else { 1.02 };
            (face, hit_y, lx, hit_y, perp_dist * cross / ray_dir_x)
        } else {
            let face = if step_y > 0 { FACE_NEG_Y } else { FACE_POS_Y };
            let ly = map_y as f64 + if step_y > 0 { -0.02 } else { 1.02 };
            (face, hit_x, hit_x, ly, perp_dist * cross / ray_dir_y)
        };

        // Texels per pixel down the column and across it. Seen at a glancing
        // angle a column spans many texels across but few down: rather than
        // pick a mip coarse enough for the across direction (a smear) or
        // fine enough for the down one (shimmer), take up to `WALL_TAPS_LOG2`
        // samples spread across, at the level that fits one tap's share.
        let v_step = TEX_SIZE as f64 / wall_h;
        let h_step = (u_per_col * 2.0 / w as f64).abs() * TEX_SIZE as f64;
        let (level, taps_log2) = aniso_filter(v_step, h_step, WALL_TAPS_LOG2);
        let bits = MipTex::bits(level);
        let ts = (1u32 << bits) as f64;

        let mut tex_uf = (wall_u - wall_u.floor()) * ts;
        if (side == 0 && ray_dir_x > 0.0) || (side == 1 && ray_dir_y < 0.0) {
            tex_uf = ts - tex_uf;
        }

        let in_map = (0..MAP_W as i32).contains(&map_x) && (0..MAP_H as i32).contains(&map_y);
        let cell = if in_map { map_y as usize * MAP_W + map_x as usize } else { 0 };
        let (variant, layer) = if in_map {
            (self.env.face_variant[cell][face] as usize, self.env.face_layer[cell][face] as usize)
        } else {
            (WV_BASE, LAYER_STEADY)
        };

        let mut light = self.env.light_at(lx, ly);
        if side == 1 {
            light = light.map(|l| (l * SIDE_LIGHT) >> 8);
        }
        let lit = self.env.lit(light, self.env.fog_vis(perp_dist), self.env.flicker[layer.min(LAYERS - 1)]);

        // The horizontal texel pair and X weight are constant down the column.
        let fu = tex_uf - 0.5;
        let u0 = fu.floor();
        // The taps sit at the middles of equal shares of the footprint.
        let foot = h_step / TEX_SIZE as f64 * ts;
        let n = (1u32 << taps_log2) as f64;
        let u_first = fu - foot / 2.0 + foot / (2.0 * n);
        let wu = ((fu - u0) * 256.0) as u32;
        let mask = (1i32 << bits) - 1;
        let step = ts / wall_h;
        // Texture V (fixed point, half-texel centred) at screen row `y`.
        let v_at = |y: f64| (((y - top_f) * step - 0.5) * FP_ONE as f64) as i64;
        // The partly covered rows: where each end of the wall cuts a row,
        // how much of it the wall covers, and V at the middle of that part.
        // A wall under a pixel tall has both ends in one row: one edge.
        let edge = |row: f64| {
            let (a, b) = (row.max(top_f), (row + 1.0).min(bot_f));
            let cov = ((b - a) * 256.0).round().clamp(0.0, 256.0) as u32;
            if row < 0.0 || row >= h as f64 || cov == 0 {
                Edge::NONE
            } else {
                Edge { row: row as i32, cov, v: v_at((a + b) / 2.0) }
            }
        };
        let (top_row, bot_row) = (top_f.floor(), bot_f.floor());
        let top_edge = if top_f > top_row { edge(top_row) } else { Edge::NONE };
        let bot_edge = if bot_f > bot_row && bot_row != top_row { edge(bot_row) } else { Edge::NONE };
        self.cols[col] = WallCol {
            top: full_top,
            bot: full_bot,
            tex: &self.tex.wall[wall_type][variant].levels[level],
            bits,
            x0: (u0 as i32 & mask) as usize,
            x1: ((u0 as i32 + 1) & mask) as usize,
            wu,
            taps_log2,
            u_fp: (u_first * FP_ONE as f64).floor() as i64,
            du_fp: (foot / n * FP_ONE as f64) as i64,
            v_top: v_at(full_top as f64 + 0.5),
            dv: (step * FP_ONE as f64) as i64,
            lit,
            edges: [top_edge, bot_edge],
        };
    }

    /// Framebuffer pixels in the rows above the HUD bar.
    pub fn view_len(&self) -> usize {
        self.fb_w * (self.fb_h - HUD_H * self.scale)
    }

    /// Render the 3D view (the stages named in `stages`) into the framebuffer
    /// rows above the HUD bar, on `self.threads` threads. Lighting must be
    /// current (`update_lighting`).
    pub fn render_view(&mut self, stages: u8) {
        // Ray basis is constant across the frame — compute the trig once.
        let dir_x = self.player.angle.cos();
        let dir_y = self.player.angle.sin();
        let plane_half = (FOV / 2.0).tan();
        let plane_x = -dir_y * plane_half;
        let plane_y = dir_x * plane_half;

        for x in 0..self.fb_w {
            self.cast_column(x, dir_x, dir_y, plane_x, plane_y);
        }
        let items = if stages & STAGE_SPRITES != 0 { self.sprite_items() } else { Vec::new() };

        let (w, h) = (self.fb_w, self.fb_h);
        let visible = self.view_len();
        let env = &self.env;
        let tex = self.tex;
        let per_level = |flats: &[u8; OUTSIDE + 1]| -> Vec<[&'static [u32]; OUTSIDE + 1]> {
            (0..TEX_MIPS).map(|l| std::array::from_fn(|i| &*tex.flats[flats[i] as usize].levels[l])).collect()
        };
        let sky_tex = env.sky.map(sky);
        let mut sky_cols = Vec::new();
        if sky_tex.is_some() {
            let turn = std::f64::consts::TAU;
            sky_cols = column_angles(w)
                .iter()
                .map(|a| {
                    let u = ((self.player.angle + a) / turn).rem_euclid(1.0) * SKY_W as f64;
                    let u0 = u.floor();
                    (u0 as usize % SKY_W, (u0 as usize + 1) % SKY_W, ((u - u0) * 256.0) as u32)
                })
                .collect();
        }
        let span = SPAN * self.scale;
        let span_bot = std::array::from_fn(|s| {
            let b = &self.wall_bot[s * span..(s + 1) * span];
            (b.iter().copied().min().unwrap_or(0), b.iter().copied().max().unwrap_or(0))
        });
        let span_top = std::array::from_fn(|s| {
            let t = &self.wall_top[s * span..(s + 1) * span];
            (t.iter().copied().max().unwrap_or(0), t.iter().copied().min().unwrap_or(0))
        });
        let view = View {
            w,
            h,
            span_bot,
            span_top,
            lava: env.floor_flat.contains(&(FLAT_LAVA as u8)).then(|| lava_drift(self.global_time)),
            scale: self.scale,
            cols: &self.cols,
            top: &self.wall_top,
            bot: &self.wall_bot,
            depth: &self.depth,
            env,
            floor_tex: per_level(&env.floor_flat),
            ceil_tex: per_level(&env.ceil_flat),
            sky: sky_tex,
            sky_cols,
            px: self.player.x,
            py: self.player.y,
            ray_left_x: dir_x - plane_x * (1.0 - 1.0 / w as f64),
            ray_left_y: dir_y - plane_y * (1.0 - 1.0 / w as f64),
            span_x: 2.0 * plane_x,
            span_y: 2.0 * plane_y,
            items: &items,
        };

        let rows = BAND_ROWS * self.scale;
        let bands = self.pixels[..visible].chunks_mut(rows * w).enumerate();
        if self.threads <= 1 {
            self.pool = None;
            for (i, band) in bands {
                view.render_band(band, i * rows, stages);
            }
        } else {
            // Threads pull bands from a shared queue, so a cheap band of sky
            // doesn't leave a thread idle while another grinds through walls.
            if self.pool.as_ref().is_none_or(|p| p.threads() != self.threads) {
                let pool = Pool::new(self.threads);
                // Fewer than asked for if the system refused some: settle for
                // those instead of starting over every frame.
                self.threads = pool.threads();
                self.pool = Some(pool);
            }
            let queue = Mutex::new(bands);
            let work = || loop {
                let next = queue.lock().unwrap_or_else(|e| e.into_inner()).next();
                match next {
                    Some((i, band)) => view.render_band(band, i * rows, stages),
                    None => break,
                }
            };
            self.pool.as_mut().expect("pool started above").run(&work);
        }
    }

    pub fn post_process(&mut self) {
        if self.pain_flash > 0.0 {
            let a = self.pain_flash.min(0.4);
            // 0..=256 fixed-point factors, hoisted so the full-screen loop is
            // pure integer (it runs on every combat frame; the old per-pixel
            // f64 version was a ~1 ms spike exactly when the player is hurt).
            let af = (a * 256.0) as u32; // red lift, ≤ 102
            let gf = ((1.0 - a * 0.4) * 256.0) as u32; // green/blue scale
            for px in self.pixels.iter_mut() {
                let c = *px;
                let r = (c >> 16) & 0xFF;
                let g = (c >> 8) & 0xFF;
                let b = c & 0xFF;
                let r = r + (((255 - r) * af) >> 8); // ≤ 255 by construction
                let g = (g * gf) >> 8;
                let b = (b * gf) >> 8;
                *px = (r << 16) | (g << 8) | b;
            }
        }
    }

    pub fn render_frame(&mut self) {
        // Helpers take a while to wake; let that overlap lighting and casting.
        if let Some(p) = self.pool.as_ref().filter(|p| p.threads() == self.threads) {
            p.wake();
        }
        self.update_lighting();
        self.render_view(STAGE_ALL);
        self.draw_overlay();

        if self.score_saved {
            self.draw_game_over_overlay();
        } else if self.player.health > 0
            && self.all_enemies_dead()
            && (self.level as usize + 1) < LEVEL_COUNT
        {
            self.draw_banner(crate::i18n::tr(self.lang, crate::i18n::Msg::LevelClear), 60, 0x40FF40);
        }

        if self.show_intro {
            self.draw_intro();
        }
    }

    /// Everything drawn over the view every frame: crosshair, gun, HUD bar,
    /// minimap, score and the pain flash.
    pub fn draw_overlay(&mut self) {
        self.draw_crosshair();
        self.gun_light = self.env.light_at(self.player.x, self.player.y);
        self.draw_weapon();
        self.draw_hud();
        self.draw_minimap();
        self.draw_score_readout();
        self.post_process();
    }
}
