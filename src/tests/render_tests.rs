//! The raycaster: wall columns, the floor/ceiling cast (both the plain and the
//! lava-aware path), the pain-flash post-process, and whole-frame composition.

use super::*;
use crate::constants::*;

/// Index of the pixel at (x, y).
fn px(g: &Game, x: usize, y: usize) -> u32 {
    g.pixels[y * SCREEN_W + x]
}

#[test]
fn lava_flows_and_nothing_else_moves_with_it() {
    use crate::render::{lava_drift, STAGE_ALL};
    let mut g = open_room();
    for row in &mut g.cur_map[1..5] {
        row[5..8].fill(b'~');
    }
    g.render_frame();
    // Without a lighting update only what reads the clock itself can change.
    g.env.decor.clear();
    g.render_view(STAGE_ALL);
    let still = g.pixels.clone();
    g.global_time += 3.0;
    g.render_view(STAGE_ALL);
    let (w, half) = (g.fb_w, g.fb_h / 2);
    let moved: Vec<usize> = (0..g.view_len()).filter(|&i| g.pixels[i] != still[i]).collect();
    assert!(moved.len() > 2000, "the lava moved: {} pixels", moved.len());
    for i in moved {
        // Floor rows at the distance of the pool, 2.5 to 5.5 cells ahead.
        let dist = half as f64 / ((i / w) as f64 - half as f64 + 0.5);
        assert!((2.3..5.7).contains(&dist), "pixel {i}, {dist} away, is not lava");
    }

    // Slow and steady, with no jump where the texture wraps.
    for k in 0..6000 {
        let (a, b) = (lava_drift(k as f64 / 60.0), lava_drift((k + 1) as f64 / 60.0));
        for (p, q) in [(a.0, b.0), (a.1, b.1)] {
            assert!((0.0..1.0).contains(&p));
            let d = (p - q).abs();
            assert!(d.min(1.0 - d) < 0.002, "jump of {d} at frame {k}");
        }
    }
}

#[test]
fn put_pixel_writes_inside_the_frame_and_ignores_everything_outside() {
    let mut g = open_room();
    g.pixels.fill(0);
    g.put_pixel(10, 20, 0x00AB_CDEF);
    assert_eq!(px(&g, 10, 20), 0x00AB_CDEF);

    // Out of bounds in every direction is a silent no-op, not a panic.
    g.put_pixel(-1, 20, 0xFFFFFF);
    g.put_pixel(10, -1, 0xFFFFFF);
    g.put_pixel(SCREEN_W as i32, 20, 0xFFFFFF);
    g.put_pixel(10, SCREEN_H as i32, 0xFFFFFF);
    assert_eq!(count_color(&g, 0x00FF_FFFF), 0);
}

#[test]
fn fill_rect_clips_to_the_frame() {
    let mut g = open_room();
    g.pixels.fill(0);
    g.fill_rect(5, 5, 4, 3, 0x0000_FF00);
    assert_eq!(count_color(&g, 0x0000_FF00), 12);

    // A rect straddling the top-left corner draws only its visible part.
    g.pixels.fill(0);
    g.fill_rect(-2, -2, 4, 4, 0x0000_00FF);
    assert_eq!(count_color(&g, 0x0000_00FF), 4);

    // Entirely off-screen draws nothing.
    g.pixels.fill(0);
    g.fill_rect(SCREEN_W as i32 + 10, 0, 5, 5, 0x00FF_0000);
    g.fill_rect(0, SCREEN_H as i32 + 10, 5, 5, 0x00FF_0000);
    g.fill_rect(-50, 0, 5, 5, 0x00FF_0000);
    assert_eq!(count_color(&g, 0x00FF_0000), 0);
}

#[test]
fn a_wall_column_records_depth_and_extent() {
    let mut g = open_room();
    g.player.x = 2.5;
    g.player.y = 8.0;
    g.player.angle = std::f64::consts::PI; // face the west wall, ~1.5 tiles away
    g.pixels.fill(0);

    let dir_x = g.player.angle.cos();
    let dir_y = g.player.angle.sin();
    let plane_half = (FOV / 2.0).tan();
    g.cast_column(SCREEN_W / 2, dir_x, dir_y, -dir_y * plane_half, dir_x * plane_half);

    assert!(g.depth[SCREEN_W / 2] > 0.0, "the column should record a distance");
    assert!(g.depth[SCREEN_W / 2] < 3.0, "and the wall is close");
    let (top, bot) = (g.wall_top[SCREEN_W / 2], g.wall_bot[SCREEN_W / 2]);
    assert!(top < SCREEN_H as i32 / 2 && bot > SCREEN_H as i32 / 2, "the band spans the horizon");

    // Casting only records the wall; the view pass paints it.
    g.render_frame();
    let mid = px(&g, SCREEN_W / 2, SCREEN_H / 2);
    assert_ne!(mid, 0, "the wall band should be painted");
}

#[test]
fn a_nearer_wall_reads_as_a_shorter_depth() {
    let mut g = open_room();
    g.player.angle = std::f64::consts::PI;
    let dir_x = g.player.angle.cos();
    let dir_y = g.player.angle.sin();
    let plane_half = (FOV / 2.0).tan();

    g.player.x = 2.0;
    g.player.y = 8.0;
    g.cast_column(SCREEN_W / 2, dir_x, dir_y, -dir_y * plane_half, dir_x * plane_half);
    let near = g.depth[SCREEN_W / 2];

    g.player.x = 10.0;
    g.cast_column(SCREEN_W / 2, dir_x, dir_y, -dir_y * plane_half, dir_x * plane_half);
    let far = g.depth[SCREEN_W / 2];

    assert!(near < far, "backing away should increase the recorded depth");
}

#[test]
fn a_ray_that_escapes_the_map_still_terminates() {
    // Every side open: the DDA has to bail on its iteration cap rather than
    // looping forever.
    let mut g = open_room();
    for y in 0..MAP_H {
        for x in 0..MAP_W {
            g.cur_map[y][x] = b'.';
        }
    }
    g.player.x = 8.0;
    g.player.y = 8.0;
    g.render_frame();
    assert!(g.depth.iter().all(|d| d.is_finite()));
}

#[test]
fn both_wall_orientations_get_shaded() {
    // North/south faces are dimmed relative to east/west ones, so a frame that
    // sees a corner should contain a spread of brightnesses.
    let mut g = open_room();
    g.player.x = 8.0;
    g.player.y = 8.0;
    g.player.angle = 0.9; // looking diagonally at a corner
    g.render_frame();
    let band: Vec<u32> = (0..SCREEN_W).map(|x| px(&g, x, SCREEN_H / 2)).collect();
    let distinct: std::collections::HashSet<u32> = band.into_iter().collect();
    assert!(distinct.len() > 10, "a diagonal view should not be one flat colour");
}

#[test]
fn the_floor_and_ceiling_are_both_filled() {
    let mut g = open_room();
    g.player.x = 8.0;
    g.player.y = 8.0;
    g.pixels.fill(0);
    g.render_frame();
    // Sample above and below the horizon, away from the HUD bar at the bottom.
    assert_ne!(px(&g, SCREEN_W / 2, SCREEN_H / 2 + 20), 0, "floor is unpainted");
    assert_ne!(px(&g, SCREEN_W / 2, SCREEN_H / 2 - 20), 0, "ceiling is unpainted");
}

#[test]
fn lava_tiles_paint_a_different_floor_than_plain_ground() {
    // Same viewpoint, same geometry — only the floor material differs.
    let plain = {
        let mut g = open_room();
        g.player.x = 8.0;
        g.player.y = 8.0;
        g.render_frame();
        px(&g, SCREEN_W / 2, SCREEN_H / 2 + 40)
    };
    let molten = {
        let mut g = open_room();
        g.player.x = 8.0;
        g.player.y = 8.0;
        for y in 0..MAP_H {
            for x in 0..MAP_W {
                if g.cur_map[y][x] == b'.' {
                    g.cur_map[y][x] = b'~';
                }
            }
        }
        g.render_frame();
        px(&g, SCREEN_W / 2, SCREEN_H / 2 + 40)
    };
    assert_ne!(plain, molten, "the hazard path should sample the lava texture");
    let r = (molten >> 16) & 0xFF;
    let b = molten & 0xFF;
    assert!(r > b, "lava should read hot (r={r}, b={b})");
}

#[test]
fn the_hazard_floor_path_handles_a_view_off_the_edge_of_the_map() {
    // Floor rays run past the map bounds; the cell lookup has to reject those
    // rather than folding them onto tile zero.
    let mut g = open_room();
    for y in 0..MAP_H {
        for x in 0..MAP_W {
            g.cur_map[y][x] = if x == 0 || y == 0 { b'~' } else { b'.' };
        }
    }
    g.player.x = 1.5;
    g.player.y = 1.5;
    for angle in [0.0, 1.5, 3.0, 4.5] {
        g.player.angle = angle;
        g.render_frame(); // must not panic or read out of bounds
    }
    assert!(any_pixel_drawn(&g));
}

#[test]
fn the_pain_flash_reddens_the_frame_and_then_lets_go() {
    let mut g = open_room();
    g.player.x = 8.0;
    g.player.y = 8.0;

    g.pain_flash = 0.0;
    g.render_frame();
    let calm = px(&g, SCREEN_W / 2, SCREEN_H / 2 + 20);

    g.pain_flash = 0.4;
    g.render_frame();
    let hurt = px(&g, SCREEN_W / 2, SCREEN_H / 2 + 20);

    let calm_r = (calm >> 16) & 0xFF;
    let hurt_r = (hurt >> 16) & 0xFF;
    let calm_b = calm & 0xFF;
    let hurt_b = hurt & 0xFF;
    assert!(hurt_r > calm_r, "red should lift under the flash");
    assert!(hurt_b < calm_b, "and the other channels should drop");
}

#[test]
fn a_full_frame_draws_every_layer_of_the_scene() {
    let mut g = open_room();
    g.player.x = 8.0;
    g.player.y = 8.0;
    put_enemy(&mut g, 0, 11.0, 8.0, EN_GRUNT);
    put_pickup(&mut g, 0, 10.0, 8.4, PU_HEALTH);
    put_barrel(&mut g, 0, 9.5, 7.6);
    g.spawn_fireball(10.5, 8.0, 8.0, 8.0, 0.0, 3.0, 12);
    g.spawn_particle(9.0, 8.0, 0.0, 0.0, 1.0, 0x00FF_00FF);
    g.muzzle_flash = 3;

    g.render_frame();
    assert!(any_pixel_drawn(&g));
}

#[test]
fn the_level_clear_banner_shows_between_levels() {
    let mut g = super::new_game();
    g.reset_game();
    g.show_intro = false;
    for e in g.enemies.iter_mut() {
        e.alive = false;
    }
    g.render_frame();
    // The banner paints full-width rules in its accent colour.
    assert!(count_color(&g, 0x0040_FF40) > SCREEN_W, "expected the LEVEL CLEAR banner");
}

#[test]
fn the_last_level_shows_no_next_level_banner() {
    let mut g = super::new_game();
    g.reset_game();
    g.show_intro = false;
    g.load_level(LEVEL_COUNT - 1);
    for e in g.enemies.iter_mut() {
        e.alive = false;
    }
    g.render_frame();
    assert!(count_color(&g, 0x0040_FF40) < SCREEN_W, "there is no level after the last one");
}

#[test]
fn the_intro_panel_covers_the_scene_on_the_first_frame() {
    let mut g = super::new_game();
    g.reset_game();
    g.show_intro = true;
    g.render_frame();
    // The intro frame is drawn in its border colour.
    assert!(count_color(&g, 0x00C0_A040) > 100, "expected the intro panel border");
}

#[test]
fn the_game_over_overlay_replaces_the_scene() {
    let mut g = open_room();
    g.player.health = 0;
    g.score_saved = true;
    g.final_rank = 1;
    g.render_frame();
    assert!(any_pixel_drawn(&g));
}

#[test]
fn rendering_works_from_inside_every_level() {
    let mut g = super::new_game();
    g.reset_game();
    g.show_intro = false;
    for n in 0..LEVEL_COUNT {
        g.load_level(n);
        for step in 0..4 {
            g.player.angle = step as f64 * std::f64::consts::FRAC_PI_2;
            g.render_frame();
            assert!(any_pixel_drawn(&g), "level {n} rendered an empty frame");
        }
    }
}

#[test]
fn the_cached_wall_column_matches_a_fresh_sample_per_pixel() {
    // The wall loop filters each texel row once and reuses it down a column;
    // it must give exactly what sampling afresh at every row does (and with
    // one tap across, that is a plain bilinear fetch).
    // Walk up to a wall so columns are magnified (many rows per texel), and
    // back off so they are minified too.
    use crate::color::{fetch_col, shade4};
    let (mut checked, mut close, mut far) = (0, 0, 0);
    // Level 1's spawn at (1.5, 1.5) has walls half a cell away to the north
    // and west (magnified) and a long open run to the east (minified).
    for angle in [1.5 * std::f64::consts::PI, std::f64::consts::PI, 0.0, 0.3] {
        let mut g = new_game();
        g.set_scale(2);
        g.load_level(0);
        g.show_intro = false;
        g.player.x = 1.5;
        g.player.y = 1.5;
        g.player.angle = angle;
        g.render_view(crate::render::STAGE_WALLS);
        for (x, c) in g.cols.iter().enumerate().step_by(37) {
            let mut band = vec![0u32; g.fb_w * g.fb_h];
            c.draw(&mut band, g.fb_w, x, 0, c.top, c.bot);
            close += (c.dv < crate::color::FP_ONE / 4) as usize;
            far += (c.dv >= crate::color::FP_ONE / 2) as usize;
            for (i, y) in (c.top..=c.bot).enumerate() {
                let v = c.v_top + i as i64 * c.dv;
                let want = shade4(c.sample(v), &c.lit);
                if c.taps_log2 == 0 {
                    assert_eq!(c.sample(v), fetch_col(c.tex, c.bits, c.x0, c.x1, c.wu, v), "one tap is a plain bilinear fetch");
                }
                assert_eq!(band[y as usize * g.fb_w + x], want, "column {x}, row {y}");
                checked += 1;
            }
        }
    }
    assert!(checked > 10_000, "only {checked} pixels compared");
    assert!(close > 0 && far > 0, "want both magnified ({close}) and minified ({far}) columns");
}

#[test]
fn a_wall_covers_exactly_its_projected_height_edges_included() {
    // Whole rows plus the partly covered ends add up to the true height
    // h / depth, not a height rounded to whole pixels; that is what keeps
    // wall edges from crawling a pixel at a time.
    let mut g = new_game();
    g.load_level(0);
    g.show_intro = false;
    let h = SCREEN_H as f64;
    let mut checked = 0;
    for step in 0..40 {
        g.player.x = 1.5 + step as f64 * 0.137;
        g.player.y = 1.5;
        g.player.angle = 0.2 + step as f64 * 0.05;
        g.render_view(crate::render::STAGE_WALLS);
        for (x, c) in g.cols.iter().enumerate() {
            let want = h / g.depth[x];
            if want >= h - 2.0 {
                continue; // clipped by the screen
            }
            let whole = (c.bot - c.top + 1) as f64;
            let ends: f64 = c.edges.iter().map(|e| e.cov as f64 / 256.0).sum();
            assert!((whole + ends - want).abs() <= 1.0 / 256.0 + 1e-9, "column {x}: {whole} + {ends} rows vs {want}");
            for e in c.edges.iter().filter(|e| e.cov > 0) {
                assert!(e.row == c.top - 1 || e.row == c.bot + 1, "an edge sits just outside the whole rows");
            }
            checked += 1;
        }
    }
    assert!(checked > 10_000);
}

#[test]
fn a_wall_end_blends_the_wall_into_what_is_behind_it() {
    // The partly covered row at a wall's top is the ceiling's colour mixed
    // with the wall's, in proportion to coverage.
    let mut g = new_game();
    g.load_level(0);
    g.show_intro = false;
    g.player.angle = 0.3;
    g.update_lighting();
    g.render_view(crate::render::STAGE_ALL);
    let with_edges = g.pixels.clone();
    let mut blended = 0;
    for (x, c) in g.cols.iter().enumerate() {
        let e = c.edges[0];
        if e.cov == 0 || e.cov == 256 {
            continue;
        }
        let px = with_edges[e.row as usize * SCREEN_W + x];
        let wall = crate::color::shade4(crate::color::fetch_col(c.tex, c.bits, c.x0, c.x1, c.wu, e.v), &c.lit);
        assert_ne!(px, 0, "edge pixel left unpainted");
        if px != wall {
            blended += 1;
        }
    }
    assert!(blended > 0, "some wall tops should be blended into the sky or ceiling");
}

#[test]
fn walls_at_a_glancing_angle_filter_across_with_several_taps() {
    // Looking down level 1's long east run, the side walls are seen edge-on
    // and need several samples across; the far wall faces the camera and
    // needs one.
    let mut g = new_game();
    g.set_scale(2);
    g.load_level(0);
    g.show_intro = false;
    g.player.x = 1.5;
    g.player.y = 1.5;
    g.player.angle = 0.0;
    g.render_view(crate::render::STAGE_WALLS);
    let taps: Vec<u32> = g.cols.iter().map(|c| 1 << c.taps_log2).collect();
    assert!(taps.iter().all(|&t| t <= 4), "at most 4 taps");
    assert!(taps.iter().any(|&t| t >= 4), "edge-on walls should take several taps: {:?}", &taps[..16]);
    assert_eq!(taps[g.fb_w / 2], 1, "the wall straight ahead faces the camera");
}

#[test]
fn the_view_is_symmetric_about_its_centre() {
    // Standing in the middle of a room facing a wall square on, column x and
    // its mirror image are the same distance away. Rays cast through the left
    // edge of each column instead of its middle put them a pixel out.
    let mut g = open_room();
    g.player.x = 8.0;
    g.player.y = 8.0;
    g.player.angle = 0.0;
    g.render_view(crate::render::STAGE_WALLS);
    for x in 0..SCREEN_W / 2 {
        let (l, r) = (g.depth[x], g.depth[SCREEN_W - 1 - x]);
        assert!((l - r).abs() < 1e-9, "column {x}: {l} against {r}");
    }
}

#[test]
fn a_floor_row_shows_the_ground_under_its_middle() {
    // Swap the floor texture from 3 units away onwards and see which rows of
    // the middle column change. That line projects 200 / 3 = 66.67 rows below
    // the horizon, so the last row past it is 266 (its middle is at 66.5).
    use crate::theme::*;
    let mut g = open_room();
    g.player.x = 2.0;
    g.player.y = 8.5;
    g.player.angle = 0.0;
    g.update_lighting();
    let mut frame = |far: usize| {
        for (i, f) in g.env.floor_flat.iter_mut().enumerate() {
            *f = if i % MAP_W >= 5 { far } else { FLAT_TILE } as u8;
        }
        g.render_view(crate::render::STAGE_ALL);
        g.pixels.clone()
    };
    let (tile, lava) = (frame(FLAT_TILE), frame(FLAT_LAVA));
    let last = (0..SCREEN_H).rfind(|y| tile[y * SCREEN_W + SCREEN_W / 2] != lava[y * SCREEN_W + SCREEN_W / 2]);
    assert_eq!(last, Some(266));
}

#[test]
fn every_floor_pixel_shows_the_flat_of_the_cell_under_it() {
    // A chequerboard of two flats has to match, pixel by pixel, a floor made
    // wholly of whichever flat lies under that pixel. Runs of pixels in one
    // cell share a texture lookup; this catches a run that spills into the
    // next cell.
    use crate::render::STAGE_FLATS;
    use crate::theme::*;
    let mut g = open_room();
    for row in g.cur_map.iter_mut() {
        row.fill(b'.');
    }
    g.set_scale(2);
    g.update_lighting();
    let is_lava = |cx: usize, cy: usize| cx < MAP_W && cy < MAP_H && (cx ^ cy) & 1 == 0;
    let mut checked = 0;
    for (px, py, angle) in [(8.0, 8.0, 0.785), (5.3, 6.1, 0.7), (2.5, 9.5, 5.6), (12.0, 3.0, 3.9)] {
        (g.player.x, g.player.y, g.player.angle) = (px, py, angle);
        let mut frame = |flat: &dyn Fn(usize) -> usize| {
            for (i, f) in g.env.floor_flat.iter_mut().enumerate() {
                *f = flat(i) as u8;
            }
            g.render_view(STAGE_FLATS);
            g.pixels.clone()
        };
        let tile = frame(&|_| FLAT_TILE);
        let lava = frame(&|_| FLAT_LAVA);
        let both = frame(&|i| if is_lava(i % MAP_W, i / MAP_W) { FLAT_LAVA } else { FLAT_TILE });
        let (w, h) = (g.fb_w, g.fb_h);
        let half_plane = (FOV / 2.0).tan();
        for y in h / 2 + 2..h - 200 {
            let dist = h as f64 / 2.0 / ((y - h / 2) as f64 + 0.5);
            for x in 0..w {
                let across = ((2 * x + 1) as f64 / w as f64 - 1.0) * half_plane;
                let wx = px + dist * (angle.cos() - angle.sin() * across);
                let wy = py + dist * (angle.sin() + angle.cos() * across);
                if (wx - wx.round()).abs() < 0.04 || (wy - wy.round()).abs() < 0.04 {
                    continue; // within a coarse texel of the next cell
                }
                let i = y * w + x;
                let want = if wx > 0.0 && wy > 0.0 && is_lava(wx as usize, wy as usize) { lava[i] } else { tile[i] };
                assert_eq!(both[i], want, "pixel ({x}, {y}) from ({px}, {py}) at {angle}, over cell ({wx:.2}, {wy:.2})");
                checked += 1;
            }
        }
    }
    assert!(checked > 500_000, "only {checked} pixels compared");
}
