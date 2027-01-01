//! On-screen UI: first-person weapon, bitmap fonts, HUD bar with animated face,
//! score readout, intro panel, banners, game-over overlay, and the minimap.

use crate::color::make_color;
use crate::constants::*;
use crate::cjk_glyphs;
use crate::difficulty::{SKILL_COLORS, SKILL_COUNT};
use crate::i18n::*;
use crate::game::Game;

/// `c` with each channel multiplied by `num/den`.
fn scale_rgb(c: u32, num: u32, den: u32) -> u32 {
    let ch = |shift: u32| ((c >> shift) & 0xFF) * num / den;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

// Big 3x5 digit font (3x3 px blocks), low 3 bits per row. Used for HUD numbers.
const GLYPH: [[u8; 5]; 10] = [
    [0x7, 0x5, 0x5, 0x5, 0x7],
    [0x2, 0x6, 0x2, 0x2, 0x7],
    [0x7, 0x1, 0x7, 0x4, 0x7],
    [0x7, 0x1, 0x7, 0x1, 0x7],
    [0x5, 0x5, 0x7, 0x1, 0x1],
    [0x7, 0x4, 0x7, 0x1, 0x7],
    [0x7, 0x4, 0x7, 0x5, 0x7],
    [0x7, 0x1, 0x1, 0x1, 0x1],
    [0x7, 0x5, 0x7, 0x5, 0x7],
    [0x7, 0x5, 0x7, 0x1, 0x7],
];

// Small 3x5 font (2x2 px blocks), encoded MSB-first: row 0 = bits 14..12.
pub(crate) const ALPHA_GLYPH: [u16; 26] = [
    0x2BED, 0x6BAE, 0x3923, 0x6B6E, 0x79A7, 0x79A4, 0x396B, 0x5BED, 0x7497, 0x126A, 0x5D35, 0x4927,
    0x5FED, 0x6B6D, 0x7B6F, 0x6BA4, 0x7B71, 0x6BAD, 0x388E, 0x7492, 0x5B6F, 0x5B6A, 0x5BFD, 0x5AAD,
    0x5A92, 0x72A7,
];

pub(crate) const DIGIT_GLYPH: [u16; 10] = [
    0x7B6F, 0x2C97, 0x62A7, 0x628E, 0x5BC9, 0x798E, 0x39EF, 0x7292, 0x7BEF, 0x7BCE,
];

/// True for characters drawn as 16×16 CJK glyphs (kana, ideographs, CJK
/// punctuation and fullwidth forms all sit at or above U+2E80).
pub fn is_wide(c: char) -> bool {
    c as u32 >= 0x2E80
}

/// Width in pixels of a string: a space is 4px, a CJK glyph 16px, anything
/// else one 8px cell of the small font.
pub fn text_width(s: &str) -> i32 {
    s.chars().map(|c| if c == ' ' { 4 } else if is_wide(c) { 16 } else { 8 }).sum()
}

/// True if `s` contains any CJK glyph, which stands taller than the Latin font.
pub fn has_wide(s: &str) -> bool {
    s.chars().any(is_wide)
}

/// Marks drawn over (or under) a base letter for French and German.
#[derive(Clone, Copy)]
enum Accent {
    Acute,
    Grave,
    Circumflex,
    Diaeresis,
    Cedilla,
}

/// An accented capital as its base letter plus a mark. Lower case folds to
/// upper, like the rest of the font.
fn accented(c: char) -> Option<(u8, Accent)> {
    use Accent::*;
    Some(match c.to_uppercase().next()? {
        'É' => (b'E', Acute),
        'È' => (b'E', Grave),
        'Ê' => (b'E', Circumflex),
        'Ë' => (b'E', Diaeresis),
        'À' => (b'A', Grave),
        'Â' => (b'A', Circumflex),
        'Ä' => (b'A', Diaeresis),
        'Î' => (b'I', Circumflex),
        'Ï' => (b'I', Diaeresis),
        'Ô' => (b'O', Circumflex),
        'Ö' => (b'O', Diaeresis),
        'Ù' => (b'U', Grave),
        'Û' => (b'U', Circumflex),
        'Ü' => (b'U', Diaeresis),
        'Ç' => (b'C', Cedilla),
        _ => return None,
    })
}

/// True if the text renderer can draw `c` in language `lang`.
pub fn can_draw(c: char, lang: usize) -> bool {
    c == ' '
        || c.is_ascii_alphanumeric()
        || "/-:.".contains(c)
        || accented(c).is_some()
        || cjk_glyph(c, lang).is_some()
}

/// The 16×16 bitmap for a CJK character: the Japanese form when the text is
/// Japanese, the Chinese form otherwise (falling back to the other table).
fn cjk_glyph(c: char, lang: usize) -> Option<&'static [u16; 16]> {
    type Table = &'static [(char, [u16; 16])];
    let find = |t: Table| t.binary_search_by_key(&c, |e| e.0).ok().map(|i| &t[i].1);
    let (first, second): (Table, Table) =
        if lang == LANG_JA { (&cjk_glyphs::JA, &cjk_glyphs::ZH) } else { (&cjk_glyphs::ZH, &cjk_glyphs::JA) };
    find(first).or_else(|| find(second))
}

impl Game {
    fn draw_digit(&mut self, d: i32, x: i32, y: i32, c: u32) {
        if !(0..=9).contains(&d) {
            return;
        }
        for ry in 0..5 {
            for rx in 0..3 {
                if GLYPH[d as usize][ry] & (1 << (2 - rx)) != 0 {
                    self.fill_rect(x + rx as i32 * 3, y + ry as i32 * 3, 3, 3, c);
                }
            }
        }
    }

    fn draw_number(&mut self, n: i32, x: i32, y: i32, c: u32) {
        let n = if n < 0 { 0 } else { n };
        let s = format!("{}", n);
        for (i, ch) in s.bytes().enumerate() {
            self.draw_digit((ch - b'0') as i32, x + i as i32 * 12, y, c);
        }
    }

    fn draw_glyph_bits(&mut self, g: u16, x: i32, y: i32, c: u32) {
        for ry in 0..5 {
            for rx in 0..3 {
                let bit = 14 - (ry * 3 + rx);
                if g & (1 << bit) != 0 {
                    self.fill_rect(x + rx as i32 * 2, y + ry as i32 * 2, 2, 2, c);
                }
            }
        }
    }

    fn draw_letter(&mut self, ch: u8, x: i32, y: i32, c: u32) {
        let mut ch = ch;
        if (b'a'..=b'z').contains(&ch) {
            ch -= 32;
        }
        if (b'A'..=b'Z').contains(&ch) {
            self.draw_glyph_bits(ALPHA_GLYPH[(ch - b'A') as usize], x, y, c);
        } else if (b'0'..=b'9').contains(&ch) {
            self.draw_glyph_bits(DIGIT_GLYPH[(ch - b'0') as usize], x, y, c);
        } else if ch == b'/' {
            self.fill_rect(x + 4, y, 2, 2, c);
            self.fill_rect(x + 2, y + 4, 2, 2, c);
            self.fill_rect(x + 2, y + 6, 2, 2, c);
            self.fill_rect(x, y + 8, 2, 2, c);
        } else if ch == b'-' {
            self.fill_rect(x, y + 4, 6, 2, c);
        } else if ch == b':' {
            self.fill_rect(x + 2, y + 2, 2, 2, c);
            self.fill_rect(x + 2, y + 6, 2, 2, c);
        } else if ch == b'.' {
            self.fill_rect(x + 2, y + 8, 2, 2, c);
        }
    }

    fn draw_accent(&mut self, a: Accent, x: i32, y: i32, c: u32) {
        // Marks sit in the three rows above the 10px-tall letter (the
        // cedilla hangs below it), so they never touch the letter itself.
        let marks: &[(i32, i32, i32, i32)] = match a {
            Accent::Acute => &[(1, -1, 2, 1), (2, -2, 2, 1), (3, -3, 2, 1)],
            Accent::Grave => &[(3, -1, 2, 1), (2, -2, 2, 1), (1, -3, 2, 1)],
            Accent::Circumflex => &[(0, -1, 2, 1), (2, -3, 2, 2), (4, -1, 2, 1)],
            Accent::Diaeresis => &[(0, -3, 2, 2), (4, -3, 2, 2)],
            Accent::Cedilla => &[(2, 10, 2, 1), (3, 11, 2, 1), (1, 12, 3, 1)],
        };
        for &(dx, dy, w, h) in marks {
            self.fill_rect(x + dx, y + dy, w, h, c);
        }
    }

    /// Draw a 16×16 CJK glyph. It stands 4px above the Latin text's top so the
    /// two scripts share a centre line.
    fn draw_cjk(&mut self, rows: &[u16; 16], x: i32, y: i32, c: u32) {
        for (r, bits) in rows.iter().enumerate() {
            for col in 0..16 {
                if bits & (0x8000 >> col) != 0 {
                    self.put_pixel(x + col, y - 4 + r as i32, c);
                }
            }
        }
    }

    /// Draw `s` in the current language's forms (this matters for CJK, where
    /// Japanese and Chinese draw some characters differently).
    pub fn draw_text(&mut self, s: &str, x: i32, y: i32, c: u32) {
        self.draw_text_lang(s, x, y, c, self.lang);
    }

    /// Draw `s` using language `lang`'s glyph forms.
    pub fn draw_text_lang(&mut self, s: &str, x: i32, y: i32, c: u32, lang: usize) {
        let mut dx = 0;
        for ch in s.chars() {
            if ch == ' ' {
                dx += 4;
            } else if is_wide(ch) {
                if let Some(rows) = cjk_glyph(ch, lang) {
                    self.draw_cjk(rows, x + dx, y, c);
                }
                dx += 16;
            } else {
                if ch.is_ascii() {
                    self.draw_letter(ch as u8, x + dx, y, c);
                } else if let Some((base, mark)) = accented(ch) {
                    self.draw_letter(base, x + dx, y, c);
                    self.draw_accent(mark, x + dx, y, c);
                }
                dx += 8;
            }
        }
    }

    /// Translated text in the current language.
    pub fn t(&self, m: Msg) -> &'static str {
        tr(self.lang, m)
    }

    pub fn draw_weapon(&mut self) {
        // Weapon sways with movement: phase tracks distance walked (so it pauses
        // when standing still) and amplitude scales with current speed.
        let mut sp = (self.player.vx * self.player.vx + self.player.vy * self.player.vy).sqrt()
            / MOVE_SPEED;
        if sp > 1.0 {
            sp = 1.0;
        }
        let ph = self.player.bob * 6.0;
        let gx = SCREEN_W as i32 / 2 + (ph.cos() * 8.0 * sp) as i32;
        let gy = SCREEN_H as i32 - 40 + (ph.sin().abs() * 7.0 * sp) as i32;

        // Each gun draws itself and reports where its muzzle tip is, so the
        // flash lines up regardless of barrel length.
        let (fx, fy) = match self.player.weapon {
            WP_SHOTGUN => self.draw_shotgun(gx, gy),
            WP_RIFLE => self.draw_rifle(gx, gy),
            _ => self.draw_pistol(gx, gy),
        };

        if self.muzzle_flash > 0 {
            self.draw_muzzle_flash(fx, fy);
        }
    }

    /// The flash at the muzzle, centred on logical pixel `(fx, fy)`: light
    /// added to the picture, hottest in the middle and falling to nothing at
    /// the rim, in full framebuffer resolution. It dies down over the frames
    /// it lasts.
    fn draw_muzzle_flash(&mut self, fx: i32, fy: i32) {
        const RADIUS: f64 = 32.0;
        let s = self.scale as f64;
        let (cx, cy, r) = ((fx as f64 + 0.5) * s, (fy as f64 + 0.5) * s, RADIUS * s);
        let power = (self.muzzle_flash as f64 / 5.0).min(1.0);
        let span = |c: f64, max: usize| ((c - r).max(0.0) as usize).min(max)..((c + r).ceil().max(0.0) as usize).min(max);
        let cols = span(cx, self.fb_w);
        let first = (cols.start as f64 + 0.5 - cx) as f32;
        let (r, power) = (r as f32, power as f32);
        for y in span(cy, self.fb_h) {
            let dy = (y as f64 + 0.5 - cy) as f32;
            // A plain loop over a slice, without a branch: it vectorizes.
            for (px, i) in self.pixels[y * self.fb_w..][cols.clone()].iter_mut().zip(0i32..) {
                let dx = first + i as f32;
                let d = (dx * dx + dy * dy).sqrt() / r;
                // A soft orange halo with a near-white core inside it.
                let rim = (1.0 - d).max(0.0);
                let halo = rim * rim * power;
                let core = (1.0 - d * 2.2).max(0.0) * power;
                let c = *px;
                let add = |sh: u32, v: f32| (((c >> sh) & 0xFF) + v as u32).min(255) << sh;
                *px = add(16, 300.0 * halo + 260.0 * core) | add(8, 170.0 * halo + 260.0 * core) | add(0, 40.0 * halo + 200.0 * core);
            }
        }
    }

    /// `fill_rect` for the gun in hand: the colour is lit by the light where
    /// the player stands, so the weapon darkens in a crypt and glows orange
    /// beside lava. Kept within a band so it never vanishes or blows out.
    fn fill_lit(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let k = self.gun_light.map(|l| l.clamp(90, 360) as u32);
        let ch = |s: u32, k: u32| ((((c >> s) & 0xFF) * k) >> 8).min(255) << s;
        self.fill_rect(x, y, w, h, ch(16, k[0]) | ch(8, k[1]) | ch(0, k[2]));
    }

    /// Pistol: a compact handgun. Returns the muzzle tip for the flash.
    fn draw_pistol(&mut self, gx: i32, gy: i32) -> (i32, i32) {
        // grip
        self.fill_lit(gx - 16, gy - 30, 32, 40, 0x402818);
        self.fill_lit(gx - 16, gy - 30, 32, 4, 0x60381C);
        self.fill_lit(gx - 16, gy - 2, 32, 4, 0x18100A);
        // slide / frame
        self.fill_lit(gx - 20, gy - 58, 40, 30, 0x383838);
        self.fill_lit(gx - 20, gy - 58, 40, 4, 0x585858);
        self.fill_lit(gx - 20, gy - 32, 40, 4, 0x181818);
        // barrel
        self.fill_lit(gx - 7, gy - 78, 14, 22, 0x202020);
        self.fill_lit(gx - 7, gy - 78, 4, 22, 0x404040);
        self.fill_lit(gx + 3, gy - 78, 4, 22, 0x101010);
        // muzzle + sight
        self.fill_lit(gx - 9, gy - 82, 18, 5, 0x101010);
        self.fill_lit(gx - 1, gy - 84, 2, 4, 0xC0C0C0);
        // trigger guard
        self.fill_lit(gx - 7, gy - 26, 14, 10, 0x202020);
        (gx, gy - 84)
    }

    /// Shotgun: the chunky pump-action (the game's original first-person gun).
    fn draw_shotgun(&mut self, gx: i32, gy: i32) -> (i32, i32) {
        // stock
        self.fill_lit(gx - 55, gy - 40, 110, 50, 0x281810);
        self.fill_lit(gx - 55, gy - 40, 110, 4, 0x60381C);
        self.fill_lit(gx - 55, gy - 8, 110, 4, 0x18100A);
        // receiver
        self.fill_lit(gx - 45, gy - 60, 90, 25, 0x383838);
        self.fill_lit(gx - 45, gy - 60, 90, 4, 0x585858);
        self.fill_lit(gx - 45, gy - 39, 90, 4, 0x181818);
        // barrel
        self.fill_lit(gx - 10, gy - 110, 20, 55, 0x202020);
        self.fill_lit(gx - 10, gy - 110, 4, 55, 0x404040);
        self.fill_lit(gx + 6, gy - 110, 4, 55, 0x101010);
        // muzzle
        self.fill_lit(gx - 12, gy - 114, 24, 6, 0x101010);
        // pump
        self.fill_lit(gx - 18, gy - 50, 36, 12, 0x402010);
        self.fill_lit(gx - 18, gy - 50, 36, 3, 0x804030);
        // sight
        self.fill_lit(gx - 1, gy - 116, 2, 4, 0xC0C0C0);
        // trigger guard
        self.fill_lit(gx - 8, gy - 30, 16, 12, 0x202020);
        (gx, gy - 116)
    }

    /// Rifle: a long-barreled tactical rifle with a magazine and handguard vents.
    fn draw_rifle(&mut self, gx: i32, gy: i32) -> (i32, i32) {
        // stock (dark green polymer)
        self.fill_lit(gx - 50, gy - 34, 100, 44, 0x23301E);
        self.fill_lit(gx - 50, gy - 34, 100, 4, 0x3C5030);
        self.fill_lit(gx - 50, gy - 2, 100, 4, 0x101810);
        // receiver
        self.fill_lit(gx - 42, gy - 56, 84, 24, 0x2E2E2E);
        self.fill_lit(gx - 42, gy - 56, 84, 4, 0x4E4E4E);
        self.fill_lit(gx - 42, gy - 36, 84, 4, 0x141414);
        // magazine
        self.fill_lit(gx - 6, gy - 30, 16, 36, 0x181818);
        self.fill_lit(gx - 6, gy - 30, 4, 36, 0x303030);
        // long barrel
        self.fill_lit(gx - 6, gy - 128, 12, 74, 0x1C1C1C);
        self.fill_lit(gx - 6, gy - 128, 4, 74, 0x383838);
        self.fill_lit(gx + 2, gy - 128, 4, 74, 0x0C0C0C);
        // handguard vents
        for i in 0..4 {
            self.fill_lit(gx - 9, gy - 116 + i * 12, 18, 5, 0x141414);
        }
        // muzzle + front sight post
        self.fill_lit(gx - 9, gy - 132, 18, 6, 0x0A0A0A);
        self.fill_lit(gx - 1, gy - 140, 2, 8, 0xB0B0B0);
        // trigger guard
        self.fill_lit(gx - 8, gy - 30, 16, 10, 0x202020);
        (gx, gy - 134)
    }

    fn draw_face(&mut self, x: i32, y: i32, hp: i32) {
        // 28x28 face block
        let skin = if hp > 60 {
            0xE0B080
        } else if hp > 30 {
            0xC09060
        } else {
            0x806040
        };
        let blood = 0x800000;
        self.fill_rect(x, y, 28, 28, skin);
        self.fill_rect(x, y, 28, 2, 0xA08060);
        self.fill_rect(x, y + 26, 28, 2, 0x604030);
        // hair
        self.fill_rect(x + 2, y, 24, 5, 0x402008);
        self.fill_rect(x + 2, y + 4, 4, 2, 0x402008);
        self.fill_rect(x + 22, y + 4, 4, 2, 0x402008);
        // eyes
        let eye_y = if hp < 30 { y + 11 } else { y + 9 };
        self.fill_rect(x + 7, eye_y, 4, 3, 0xFFFFFF);
        self.fill_rect(x + 17, eye_y, 4, 3, 0xFFFFFF);
        // Rounded, not truncated: a raw `as i32` of a ±1 sine is 0 for all but
        // the two exact extremes, so the eyes never actually moved.
        let pupil_off = (self.global_time * 1.7).sin().round() as i32;
        self.fill_rect(x + 8 + pupil_off, eye_y, 2, 3, 0x000000);
        self.fill_rect(x + 18 + pupil_off, eye_y, 2, 3, 0x000000);
        // nose
        self.fill_rect(x + 13, y + 13, 2, 4, 0xA07050);
        // mouth depends on health
        if hp > 60 {
            self.fill_rect(x + 9, y + 20, 10, 2, 0x401010);
        } else if hp > 30 {
            self.fill_rect(x + 10, y + 21, 8, 2, 0x301010);
        } else {
            self.fill_rect(x + 9, y + 22, 10, 2, 0x200808);
            self.fill_rect(x + 9, y + 20, 2, 2, 0x301010);
            self.fill_rect(x + 17, y + 20, 2, 2, 0x301010);
        }
        // blood for low health
        if hp < 50 {
            self.fill_rect(x + 5, y + 6, 2, 4, blood);
            self.fill_rect(x + 21, y + 8, 2, 6, blood);
        }
        if hp < 25 {
            self.fill_rect(x + 12, y + 5, 4, 3, blood);
            self.fill_rect(x + 10, y + 8, 2, 3, blood);
        }
        if hp <= 0 {
            // X over eyes
            for i in 0..4 {
                self.put_pixel(x + 7 + i, eye_y + i, 0x000000);
                self.put_pixel(x + 10 - i, eye_y + i, 0x000000);
                self.put_pixel(x + 17 + i, eye_y + i, 0x000000);
                self.put_pixel(x + 20 - i, eye_y + i, 0x000000);
            }
        }
    }

    pub fn draw_hud(&mut self) {
        let bar_y = (SCREEN_H - HUD_H) as i32;
        // gradient background bar, opaque: `render_view` leaves these rows out
        for y in bar_y..SCREEN_H as i32 {
            let t = (y - bar_y) * 255 / HUD_H as i32;
            let c = make_color(32 + t / 8, 28 + t / 8, 24 + t / 10);
            self.fill_rect(0, y, SCREEN_W as i32, 1, c);
        }
        self.fill_rect(0, bar_y, SCREEN_W as i32, 2, 0xA08060);
        self.fill_rect(0, bar_y + 2, SCREEN_W as i32, 1, 0x402010);

        // dividers
        let mut dx = 110;
        while dx <= SCREEN_W as i32 - 110 {
            self.fill_rect(dx, bar_y + 6, 2, 44, 0x281810);
            self.fill_rect(dx + 2, bar_y + 6, 1, 44, 0x60381C);
            dx += SCREEN_W as i32 - 220;
        }

        // Face panel center
        let fx = SCREEN_W as i32 / 2 - 14;
        let fy = bar_y + 14;
        self.fill_rect(fx - 4, fy - 4, 36, 36, 0x100804);
        self.draw_face(fx, fy, self.player.health);

        // Health
        let hc = if self.player.health > 50 {
            0x40E040
        } else if self.player.health > 20 {
            0xE0E040
        } else {
            0xE04040
        };
        self.draw_text(self.t(Msg::Health), 20, bar_y + 6, 0xC0A080);
        self.draw_number(self.player.health, 20, bar_y + 18, hc);

        // Ammo
        self.draw_text(self.t(Msg::Ammo), SCREEN_W as i32 - 80, bar_y + 6, 0xC0A080);
        self.draw_number(self.player.ammo, SCREEN_W as i32 - 80, bar_y + 18, 0xE0E060);

        // Current weapon
        let wname = match self.player.weapon {
            WP_SHOTGUN => self.t(Msg::Shotgun),
            WP_RIFLE => self.t(Msg::Rifle),
            _ => self.t(Msg::Pistol),
        };
        self.draw_text(self.t(Msg::Weapon), 120, bar_y + 6, 0xC0A080);
        // Two rows of CJK need more room than the 12px between Latin rows.
        let drop = if has_wide(wname) { 6 } else { 0 };
        self.draw_text(wname, 120, bar_y + 18 + drop, 0x80C0E0);

        // Level + kills
        let alive = self.enemies[..self.level_enemy_count.max(0) as usize]
            .iter()
            .filter(|e| e.alive)
            .count() as i32;
        let kills = self.level_enemy_count - alive;

        let buf = trf(self.lang, Msg::Level, &[&(self.level + 1)]);
        self.draw_text(&buf, 20, SCREEN_H as i32 - 14, 0xE0C080);

        let buf = trf(self.lang, Msg::Kills, &[&kills, &self.level_enemy_count]);
        let kw = text_width(&buf);
        self.draw_text(&buf, SCREEN_W as i32 - kw - 20, SCREEN_H as i32 - 14, 0xC0A080);
    }

    pub fn draw_score_readout(&mut self) {
        let buf = trf(self.lang, Msg::Score, &[&self.score]);
        let w = text_width(&buf);
        // CJK glyphs stand 4px taller each way, so the box grows to fit.
        let pad = if has_wide(&buf) { 4 } else { 0 };
        self.fill_rect(6, 6 - pad, w + 8, 14 + 2 * pad, 0x101010);
        self.fill_rect(6, 6 - pad, w + 8, 1, 0x806020);
        self.fill_rect(6, 19 + pad, w + 8, 1, 0x402010);
        self.draw_text(&buf, 10, 8, 0xFFE060);
    }

    pub fn draw_game_over_overlay(&mut self) {
        let is_victory = self.player.health > 0;
        let title = if is_victory { self.t(Msg::Victory) } else { self.t(Msg::YouDied) };
        let title_c = if is_victory { 0x40E0FF } else { 0xFF4040 };

        // Dim the play area, tint by outcome
        let limit = self.view_len();
        for px in self.pixels[..limit].iter_mut() {
            let c = *px;
            let mut r = ((c >> 16) & 0xFF) as i32;
            let mut g = ((c >> 8) & 0xFF) as i32;
            let mut b = (c & 0xFF) as i32;
            if is_victory {
                r /= 3;
                g = g / 3 + 20;
                b = b / 3 + 30;
            } else {
                r = r / 2 + 50;
                g /= 4;
                b /= 4;
            }
            *px = make_color(r, g, b);
        }

        let mut y = 40;
        let tw = text_width(title);
        self.draw_text(title, (SCREEN_W as i32 - tw) / 2, y, title_c);

        y += 32;
        let sbuf = trf(self.lang, Msg::Score, &[&self.score]);
        self.draw_text(&sbuf, (SCREEN_W as i32 - text_width(&sbuf)) / 2, y, 0xFFE060);

        y += 16;
        let kbuf = trf(self.lang, Msg::SkillLine, &[&skill_name(self.lang, self.skill)]);
        let kc = SKILL_COLORS[self.skill];
        self.draw_text(&kbuf, (SCREEN_W as i32 - text_width(&kbuf)) / 2, y, kc);

        y += 22;
        if self.final_rank > 0 {
            let rbuf = trf(self.lang, Msg::NewHighScore, &[&self.final_rank]);
            self.draw_text(&rbuf, (SCREEN_W as i32 - text_width(&rbuf)) / 2, y, 0x60FF60);
            y += 22;
        }

        y += 14;
        self.draw_text(
            self.t(Msg::HighScores),
            (SCREEN_W as i32 - text_width(self.t(Msg::HighScores))) / 2,
            y,
            0xE0E0E0,
        );

        y += 22;
        for i in 0..MAX_HIGHSCORES {
            let buf = format!("{}. {}", i + 1, self.high_scores[i]);
            let c = if self.final_rank == i as i32 + 1 { 0x60FF60 } else { 0xC0A080 };
            self.draw_text(&buf, (SCREEN_W as i32 - text_width(&buf)) / 2, y, c);
            y += 14;
        }

        y += 20;
        if ((self.global_time * 2.0) as i32) & 1 != 0 {
            self.draw_text(
                self.t(Msg::PressRestart),
                (SCREEN_W as i32 - text_width(self.t(Msg::PressRestart))) / 2,
                y,
                0x40E040,
            );
        }
    }

    pub fn draw_crosshair(&mut self) {
        let cx = SCREEN_W as i32 / 2;
        let cy = SCREEN_H as i32 / 2 - 30;
        for i in -5..=5 {
            if (-1..=1).contains(&i) {
                continue;
            }
            self.put_pixel(cx + i, cy, 0xE0E0E0);
            self.put_pixel(cx, cy + i, 0xE0E0E0);
        }
        self.put_pixel(cx, cy, 0xFF4040);
    }

    pub fn draw_banner(&mut self, text: &str, y: i32, c: u32) {
        let tw = text_width(text);
        let tx = (SCREEN_W as i32 - tw) / 2;
        self.fill_rect(0, y - 10, SCREEN_W as i32, 3, c);
        self.fill_rect(0, y + 12, SCREEN_W as i32, 3, c);
        let pad = if has_wide(text) { 4 } else { 0 };
        self.fill_rect(tx - 10, y - 5 - pad, tw + 20, 12 + 2 * pad, 0x101010);
        self.draw_text(text, tx, y - 3, c);
    }

    pub fn draw_intro(&mut self) {
        let x0 = 70;
        let y0 = 20;
        let w = SCREEN_W as i32 - 140;
        let h = 360;

        // dim and tint background panel
        // Whole rows as slices, so the loop vectorizes: this runs over most of
        // the frame, every frame the title is up. No channel can pass 255.
        let s = self.scale;
        let (xa, xb) = (x0 as usize * s, (x0 + w) as usize * s);
        for row in self.pixels.chunks_exact_mut(self.fb_w).take((y0 + h) as usize * s).skip(y0 as usize * s) {
            for px in &mut row[xa..xb] {
                let c = *px;
                let (r, g, b) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
                *px = ((r / 4 + 10) << 16) | ((g / 5) << 8) | (b / 5);
            }
        }

        // double-line border
        self.fill_rect(x0, y0, w, 3, 0xC0A040);
        self.fill_rect(x0, y0 + h - 3, w, 3, 0xC0A040);
        self.fill_rect(x0, y0, 3, h, 0xC0A040);
        self.fill_rect(x0 + w - 3, y0, 3, h, 0xC0A040);
        self.fill_rect(x0 + 6, y0 + 6, w - 12, 1, 0x603018);
        self.fill_rect(x0 + 6, y0 + h - 7, w - 12, 1, 0x603018);
        self.fill_rect(x0 + 6, y0 + 6, 1, h - 12, 0x603018);
        self.fill_rect(x0 + w - 7, y0 + 6, 1, h - 12, 0x603018);

        // title
        self.draw_text(
            "DOOM CLONE",
            x0 + (w - text_width("DOOM CLONE")) / 2,
            y0 + 18,
            0xFFC040,
        );
        // Top right: the language, named in its own script, and the key that
        // cycles it.
        let label = format!("{} ", self.t(Msg::Language));
        let name = LANG_NAMES[self.lang];
        let lw = text_width("L ") + text_width(&label) + text_width(name);
        let mut lxp = x0 + w - 16 - lw;
        self.draw_text("L", lxp, y0 + 18, 0x60C0FF);
        lxp += text_width("L ");
        self.draw_text(&label, lxp, y0 + 18, 0xC0C0C0);
        self.draw_text_lang(name, lxp + text_width(&label), y0 + 18, 0xFFC040, self.lang);

        self.draw_text(
            self.t(Msg::Controls),
            x0 + (w - text_width(self.t(Msg::Controls))) / 2,
            y0 + 42,
            0xE0E0E0,
        );

        let lx = x0 + 60;
        let mut ty = y0 + 64;
        for (key, action) in [
            ("W S", self.t(Msg::Move)),
            ("A D", self.t(Msg::Strafe)),
            (self.t(Msg::KeyArrows), self.t(Msg::Turn)),
            (self.t(Msg::KeySpace), self.t(Msg::Shoot)),
            ("1 2 3", self.t(Msg::Weapon)),
            ("R", self.t(Msg::Restart)),
            ("ESC", self.t(Msg::Quit)),
        ] {
            self.draw_text(key, lx, ty, 0x60C0FF);
            self.draw_text(action, lx + 160, ty, 0xC0C0C0);
            ty += 15;
        }
        ty += 2;

        // divider
        self.fill_rect(x0 + 30, ty, w - 60, 1, 0x60381C);
        ty += 10;
        self.draw_skill_slider(x0, w, ty);
        ty += 66;

        // divider
        self.fill_rect(x0 + 30, ty, w - 60, 1, 0x60381C);
        ty += 10;

        self.draw_text(
            self.t(Msg::HighScores),
            x0 + (w - text_width(self.t(Msg::HighScores))) / 2,
            ty,
            0xFFC040,
        );
        ty += 16;

        for i in 0..MAX_HIGHSCORES {
            let buf = format!("{}. {}", i + 1, self.high_scores[i]);
            self.draw_text(&buf, x0 + (w - text_width(&buf)) / 2, ty, 0xC0A080);
            ty += 12;
        }
        ty += 6;

        // blinking prompt
        if ((self.global_time * 2.0) as i32) & 1 != 0 {
            self.draw_text(
                self.t(Msg::PressStart),
                x0 + (w - text_width(self.t(Msg::PressStart))) / 2,
                ty,
                0x40E040,
            );
        }
    }

    /// The difficulty slider: one segment per skill, lit up to the current one
    /// in its gradient colour, with a knob on the selection and arrows that dim
    /// at the ends. Centred in the panel column `x0..x0+w`, top at `y`.
    fn draw_skill_slider(&mut self, x0: i32, w: i32, y: i32) {
        let label = self.t(Msg::Difficulty);
        self.draw_text(label, x0 + (w - text_width(label)) / 2, y, 0xE0E0E0);

        let seg_w = 48;
        let gap = 6;
        let n = SKILL_COUNT as i32;
        let bar_w = n * seg_w + (n - 1) * gap;
        let bx = x0 + (w - bar_w) / 2;
        let by = y + 20;
        let bh = 10;
        let sel = self.skill as i32;
        for i in 0..n {
            let sx = bx + i * (seg_w + gap);
            let c = SKILL_COLORS[i as usize];
            if i <= sel {
                self.fill_rect(sx, by, seg_w, bh, c);
            } else {
                // Unlit: a dark well with the colour as a thin rim, so the
                // whole gradient stays visible.
                self.fill_rect(sx, by, seg_w, bh, 0x201008);
                self.fill_rect(sx, by + bh - 2, seg_w, 2, scale_rgb(c, 1, 3));
            }
        }
        // Knob over the selected segment.
        let kx = bx + sel * (seg_w + gap) + seg_w / 2 - 4;
        self.fill_rect(kx, by - 4, 8, bh + 8, 0x101010);
        self.fill_rect(kx + 1, by - 3, 6, bh + 6, 0xF0F0F0);

        // Arrows either side, dimmed when the slider can't go that way.
        let ay = by + bh / 2;
        let lc = if sel > 0 { 0xF0F0F0 } else { 0x403020 };
        let rc = if sel < n - 1 { 0xF0F0F0 } else { 0x403020 };
        for k in 0..5 {
            self.fill_rect(bx - 18 + k, ay - k, 1, 2 * k + 1, lc);
            self.fill_rect(bx + bar_w + 17 - k, ay - k, 1, 2 * k + 1, rc);
        }

        let name = skill_name(self.lang, self.skill);
        let nc = SKILL_COLORS[self.skill];
        self.draw_text(name, x0 + (w - text_width(name)) / 2, by + 18, nc);
        let hint = self.t(Msg::ChangeHint);
        self.draw_text(hint, x0 + (w - text_width(hint)) / 2, by + 34, 0x807060);
    }

    pub fn draw_minimap(&mut self) {
        let mx0 = SCREEN_W as i32 - 100;
        let my0 = 8;
        let cell = 5;
        self.fill_rect(
            mx0 - 2,
            my0 - 2,
            MAP_W as i32 * cell + 4,
            MAP_H as i32 * cell + 4,
            0x101010,
        );
        for y in 0..MAP_H {
            for x in 0..MAP_W {
                let c = match self.cur_map[y][x] {
                    b'.' => 0x303030,
                    b'#' => 0x808080,
                    b'=' => 0xA04030,
                    b'B' => 0x4060A0,
                    b'D' => 0x805020,
                    b'H' => 0x602010,
                    b'T' => 0x2F6A70,
                    b'~' => 0xE05018, // lava reads hot even at minimap size
                    _ => 0x404040,
                };
                self.fill_rect(mx0 + x as i32 * cell, my0 + y as i32 * cell, cell - 1, cell - 1, c);
            }
        }
        // barrels (drawn under the enemies so a blip is never hidden)
        for i in 0..MAX_BARRELS {
            if !self.barrels[i].alive {
                continue;
            }
            let px = mx0 + (self.barrels[i].x * cell as f64) as i32;
            let py = my0 + (self.barrels[i].y * cell as f64) as i32;
            self.fill_rect(px - 1, py - 1, 2, 2, 0x907020);
        }
        // enemies, coloured by kind
        for i in 0..MAX_ENEMIES {
            if !self.enemies[i].alive {
                continue;
            }
            let c = match self.enemies[i].kind {
                EN_IMP => 0xE04020,
                EN_WRAITH => 0x60D0FF,
                EN_BARON => 0xFF80E0,
                _ => 0xC0C040,
            };
            // Barons get a fatter blip — they're the ones worth routing around.
            let sz = if self.enemies[i].kind == EN_BARON { 4 } else { 3 };
            let px = mx0 + (self.enemies[i].x * cell as f64) as i32;
            let py = my0 + (self.enemies[i].y * cell as f64) as i32;
            self.fill_rect(px - 1, py - 1, sz, sz, c);
        }
        // pickups
        for i in 0..MAX_PICKUPS {
            if !self.pickups[i].alive {
                continue;
            }
            let c = if self.pickups[i].kind == PU_HEALTH { 0xE04040 } else { 0xE0C040 };
            let px = mx0 + (self.pickups[i].x * cell as f64) as i32;
            let py = my0 + (self.pickups[i].y * cell as f64) as i32;
            self.put_pixel(px, py, c);
            self.put_pixel(px + 1, py, c);
            self.put_pixel(px, py + 1, c);
        }
        // player
        let ppx = mx0 + (self.player.x * cell as f64) as i32;
        let ppy = my0 + (self.player.y * cell as f64) as i32;
        self.fill_rect(ppx - 1, ppy - 1, 3, 3, 0x40E040);
        let dx = (self.player.angle.cos() * 4.0) as i32;
        let dy = (self.player.angle.sin() * 4.0) as i32;
        for s in 0..4 {
            self.put_pixel(ppx + dx * s / 4, ppy + dy * s / 4, 0x80FF80);
        }
    }
}
