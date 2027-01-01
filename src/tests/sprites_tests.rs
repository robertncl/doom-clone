//! Billboard sprites: enemies of each kind, pickups, fireballs, barrels and
//! particles — including depth occlusion, clipping and the near/far sampling
//! paths.
//!
//! The procedural sprite functions are driven through a real frame rather than
//! called directly: a close-up billboard samples the whole `u,v` square, so one
//! render covers the shape's branches the way the game actually hits them.

use super::*;
use crate::constants::*;

/// A room with the camera at a known spot looking east down a clear corridor.
fn corridor() -> Game {
    let mut g = open_room();
    g.player.x = 2.5;
    g.player.y = 8.0;
    g.player.angle = 0.0;
    // Sit on the last level: `sprite_pixels` clears the enemies for its
    // baseline pass, and on any earlier level an empty room would raise the
    // LEVEL CLEAR banner across the very region being compared.
    g.level = LEVEL_COUNT as i32 - 1;
    g
}

/// How many pixels of the 3D viewport the scene's entities are responsible for:
/// render as-is, strip every entity, render the identical view again, and count
/// the difference. Comparing against a re-render of the *same* game keeps the
/// map and camera identical, and the window excludes the HUD strips — the
/// minimap and kill counter also react to entities, which would otherwise show
/// up as "sprite" pixels.
fn sprite_pixels(g: &mut Game) -> usize {
    g.render_frame();
    let with = g.pixels.clone();
    g.reset_transients();
    g.render_frame();

    let (x1, y0, y1) = (SCREEN_W - 110, 24, SCREEN_H - 56);
    let mut n = 0;
    for y in y0..y1 {
        for x in 0..x1 {
            if with[y * SCREEN_W + x] != g.pixels[y * SCREEN_W + x] {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn every_enemy_kind_draws_at_close_range() {
    for kind in [EN_GRUNT, EN_IMP, EN_WRAITH, EN_BARON] {
        let mut g = corridor();
        put_enemy(&mut g, 0, 5.0, 8.0, kind);
        let n = sprite_pixels(&mut g);
        assert!(n > 2000, "enemy kind {kind} drew only {n} pixels");
    }
}

#[test]
fn a_baron_has_a_bigger_silhouette_than_a_grunt() {
    let grunt = {
        let mut g = corridor();
        put_enemy(&mut g, 0, 7.0, 8.0, EN_GRUNT);
        sprite_pixels(&mut g)
    };
    let baron = {
        let mut g = corridor();
        put_enemy(&mut g, 0, 7.0, 8.0, EN_BARON);
        sprite_pixels(&mut g)
    };
    assert!(baron > grunt, "the baron should loom larger ({baron} vs {grunt})");
}

#[test]
fn a_wraith_is_drawn_see_through() {
    // Against the same backdrop, a translucent sprite leaves more of the wall
    // showing than an opaque one of similar size.
    let mut g = corridor();
    put_enemy(&mut g, 0, 5.0, 8.0, EN_WRAITH);
    g.render_frame();
    let wraith_frame = g.pixels.clone();

    let mut g2 = corridor();
    put_enemy(&mut g2, 0, 5.0, 8.0, EN_GRUNT);
    g2.render_frame();

    assert_ne!(wraith_frame, g2.pixels, "the two kinds should not render identically");
}

#[test]
fn enemies_animate_between_frames() {
    let mut g = corridor();
    put_enemy(&mut g, 0, 6.0, 8.0, EN_IMP);
    g.render_frame();
    let first = g.pixels.clone();
    g.enemies[0].anim += 1.3;
    g.render_frame();
    assert_ne!(first, g.pixels, "the animation phase should change the sprite");
}

#[test]
fn a_hit_enemy_flashes_white() {
    let mut g = corridor();
    put_enemy(&mut g, 0, 5.0, 8.0, EN_GRUNT);
    g.render_frame();
    let normal = g.pixels.clone();
    g.enemies[0].hit_flash = 0.15;
    g.render_frame();
    assert_ne!(normal, g.pixels, "a hit flash should change how it's drawn");
}

#[test]
fn a_killed_enemy_falls_to_the_floor_and_fades() {
    // Pixels drawn for a dead grunt with this much of its fall and flash left.
    let fallen = |dying: f64, hit_flash: f64| {
        let mut g = corridor();
        put_enemy(&mut g, 0, 5.0, 8.0, EN_GRUNT);
        g.enemies[0].alive = false;
        g.enemies[0].dying = dying;
        g.enemies[0].hit_flash = hit_flash;
        sprite_pixels(&mut g)
    };
    let drawn = [1.0, 0.6, 0.3, 0.1].map(|left| fallen(DEATH_TIME * left, 0.0));
    assert!(drawn[0] > 500, "it starts at full size: {drawn:?}");
    assert!(drawn.windows(2).all(|w| w[1] < w[0]) && drawn[3] > 0, "and shrinks away: {drawn:?}");
    // Gone at the end, even if the flash of the last hit never ran out (the
    // player died in the same moment, which stops the enemies' clocks).
    assert_eq!(fallen(0.0, 0.1), 0);
}

#[test]
fn an_enemy_behind_the_camera_is_not_drawn() {
    let mut g = corridor();
    put_enemy(&mut g, 0, 1.2, 8.0, EN_GRUNT); // behind us, facing east
    assert_eq!(sprite_pixels(&mut g), 0);
}

#[test]
fn an_enemy_behind_a_wall_is_hidden_by_the_depth_buffer() {
    let mut g = corridor();
    for y in 0..MAP_H {
        g.cur_map[y][5] = b'#'; // wall across the corridor
    }
    put_enemy(&mut g, 0, 8.0, 8.0, EN_GRUNT); // beyond it
    assert_eq!(sprite_pixels(&mut g), 0, "the wall should occlude it completely");
}

#[test]
fn an_enemy_off_to_the_side_is_clipped_not_wrapped() {
    let mut g = corridor();
    // Far enough off-axis to sit outside the view frustum.
    put_enemy(&mut g, 0, 3.0, 13.5, EN_GRUNT);
    g.render_frame(); // must not panic on the clipped billboard
    assert!(any_pixel_drawn(&g));
}

#[test]
fn a_very_close_enemy_takes_the_single_sample_path() {
    // Huge billboards skip supersampling; this exercises that branch and the
    // clipping that goes with a sprite larger than the screen.
    let mut g = corridor();
    put_enemy(&mut g, 0, 2.9, 8.0, EN_BARON);
    g.render_frame();
    assert!(any_pixel_drawn(&g));
}

#[test]
fn distance_dims_a_sprite() {
    let near = {
        let mut g = corridor();
        put_enemy(&mut g, 0, 4.0, 8.0, EN_GRUNT);
        g.render_frame();
        g.pixels.iter().map(|p| ((p >> 16) & 0xFF) as u64).sum::<u64>()
    };
    let far = {
        let mut g = corridor();
        put_enemy(&mut g, 0, 12.0, 8.0, EN_GRUNT);
        g.render_frame();
        g.pixels.iter().map(|p| ((p >> 16) & 0xFF) as u64).sum::<u64>()
    };
    assert_ne!(near, far, "distance shading should change the frame's brightness");
}

#[test]
fn every_pickup_kind_draws() {
    for kind in [PU_HEALTH, PU_AMMO, PU_SHOTGUN, PU_RIFLE] {
        let mut g = corridor();
        put_pickup(&mut g, 0, 5.0, 8.0, kind);
        let n = sprite_pixels(&mut g);
        assert!(n > 300, "pickup kind {kind} drew only {n} pixels");
    }
}

#[test]
fn pickups_bob_over_time() {
    let mut g = corridor();
    put_pickup(&mut g, 0, 5.0, 8.0, PU_HEALTH);
    g.render_frame();
    let first = g.pixels.clone();
    g.global_time += 0.7;
    g.render_frame();
    assert_ne!(first, g.pixels, "the bob should shift it on screen");
}

#[test]
fn a_distant_pickup_is_still_drawn_at_its_minimum_size() {
    let mut g = corridor();
    put_pickup(&mut g, 0, 14.2, 8.0, PU_AMMO);
    assert!(sprite_pixels(&mut g) > 0, "far pickups clamp to a visible minimum");
}

#[test]
fn a_barrel_draws_and_can_be_occluded() {
    let mut g = corridor();
    put_barrel(&mut g, 0, 5.0, 8.0);
    assert!(sprite_pixels(&mut g) > 500);

    let mut g = corridor();
    for y in 0..MAP_H {
        g.cur_map[y][5] = b'#';
    }
    put_barrel(&mut g, 0, 8.0, 8.0);
    assert_eq!(sprite_pixels(&mut g), 0);

    let mut g = corridor();
    put_barrel(&mut g, 0, 1.2, 8.0); // behind the camera
    assert_eq!(sprite_pixels(&mut g), 0);
}

#[test]
fn a_fireball_draws_as_a_glowing_ball() {
    let mut g = corridor();
    g.spawn_fireball(5.0, 8.0, 2.5, 8.0, 0.0, 3.0, 12);
    assert!(sprite_pixels(&mut g) > 200);

    // ...and one behind the camera has no on-screen position to draw at.
    let mut g = corridor();
    g.spawn_fireball(1.2, 8.0, 0.5, 8.0, 0.0, 3.0, 12);
    assert!(g.project(g.fireballs[0].x, g.fireballs[0].y).is_none());
    g.render_frame(); // and rendering with it there is fine
}

#[test]
fn a_fireball_behind_you_still_lights_the_room() {
    // The ball itself is off screen, but its glow reaches the floor ahead.
    let mut g = corridor();
    g.spawn_fireball(1.6, 8.0, 0.5, 8.0, 0.0, 3.0, 12);
    let lit = sprite_pixels(&mut g);
    assert!(lit > 0, "the fireball's light should change the view");
}

#[test]
fn a_distant_fireball_clamps_to_a_minimum_size() {
    let mut g = corridor();
    g.spawn_fireball(14.0, 8.0, 2.5, 8.0, 0.0, 3.0, 12);
    assert!(sprite_pixels(&mut g) > 0);
}

#[test]
fn a_fireball_behind_a_wall_is_occluded() {
    let mut g = corridor();
    for y in 0..MAP_H {
        g.cur_map[y][5] = b'#';
    }
    g.spawn_fireball(8.0, 8.0, 2.5, 8.0, 0.0, 3.0, 12);
    assert_eq!(sprite_pixels(&mut g), 0);
}

#[test]
fn particles_draw_and_fade() {
    let mut g = corridor();
    g.spawn_particle(5.0, 8.0, 0.0, 0.0, 1.0, 0x00FF_FFFF);
    assert!(sprite_pixels(&mut g) > 0);

    // Behind the camera, off the side, and behind a wall: all skipped.
    let mut g = corridor();
    g.spawn_particle(1.0, 8.0, 0.0, 0.0, 1.0, 0x00FF_FFFF);
    g.spawn_particle(5.0, 1.2, 0.0, 0.0, 1.0, 0x00FF_FFFF);
    g.render_frame();

    let mut g = corridor();
    for y in 0..MAP_H {
        g.cur_map[y][5] = b'#';
    }
    g.spawn_particle(8.0, 8.0, 0.0, 0.0, 1.0, 0x00FF_FFFF);
    assert_eq!(sprite_pixels(&mut g), 0);
}

#[test]
fn a_long_lived_particle_is_drawn_at_full_brightness() {
    // Life over 1.0 clamps the fade factor rather than overshooting it.
    let mut g = corridor();
    g.spawn_particle(5.0, 8.0, 0.0, 0.0, 3.0, 0x00FF_FFFF);
    assert!(sprite_pixels(&mut g) > 0);
}

/// The discs in this frame's draw list: height on screen, radius and colour.
fn dots(g: &Game) -> Vec<(f64, f64, u32)> {
    let dot = |i: &crate::sprites::Item| match *i {
        crate::sprites::Item::Dot { cy, r, color, .. } => Some((cy, r, color)),
        _ => None,
    };
    g.sprite_items().iter().filter_map(dot).collect()
}

#[test]
fn blood_is_lit_by_the_room_and_sparks_shine_by_themselves() {
    let color_in = |light: i32, spawn: fn(&mut Game)| {
        let mut g = corridor();
        g.update_lighting();
        g.env.lightmap.fill([light; 3]);
        spawn(&mut g);
        dots(&g)[0].2
    };
    let blood: fn(&mut Game) = |g| g.spawn_blood(5.0, 8.0, 1);
    let sparks: fn(&mut Game) = |g| g.spawn_sparks(5.0, 8.0);
    let red = |c: u32| (c >> 16) & 0xFF;
    assert!(red(color_in(256, blood)) > red(color_in(110, blood)) + 40, "blood should be darker in a dark room");
    assert_eq!(color_in(256, sparks), color_in(110, sparks), "a spark needs no light");
}

#[test]
fn particles_are_drawn_at_their_height() {
    // They used to hang at eye height in a row, whatever threw them.
    let mut g = corridor();
    g.update_lighting();
    g.spawn_particle(5.0, 8.0, 0.0, 0.0, 1.0, 0x00FF_FFFF);
    let wall = SCREEN_H as f64 / 2.5; // a wall's height on screen, 2.5 away
    let row = |g: &mut Game, z: f64| {
        g.parts[0].z = z;
        dots(g)[0].0
    };
    let mid = SCREEN_H as f64 / 2.0;
    assert!((row(&mut g, 0.5) - mid).abs() < 1e-6, "eye height is the horizon");
    assert!((row(&mut g, 0.0) - (mid + wall / 2.0)).abs() < 1e-6, "the floor is where the walls end");
    assert!((row(&mut g, 1.0) - (mid - wall / 2.0)).abs() < 1e-6, "and the ceiling where they start");
}

#[test]
fn a_spark_burns_down_to_nothing() {
    let mut g = corridor();
    g.update_lighting();
    g.spawn_particle(4.0, 8.0, 0.0, 0.0, 1.0, 0x00FF_FFFF);
    let mut radius = |life: f64| {
        g.parts[0].life = life;
        dots(&g)[0].1
    };
    assert_eq!(radius(1.0), radius(0.5), "it holds its size for most of its life");
    assert!(radius(0.1) < radius(0.5) * 0.5, "then shrinks away");
}

#[test]
fn a_spark_never_darkens_what_is_behind_it() {
    // A fireball's trail can pass in front of the ball, whose core is
    // brighter than any ember: painted over it, embers were dark blobs.
    let mut g = corridor();
    g.spawn_fireball(5.0, 8.0, 2.5, 8.0, 0.0, 3.0, 12);
    g.render_frame();
    let ball = g.pixels.clone();
    g.spawn_particle(4.0, 8.0, 0.0, 0.0, 1.0, 0x00FF_A040);
    g.render_frame();
    let mut brighter = 0;
    for (now, was) in g.pixels.iter().zip(&ball) {
        for s in [16, 8, 0] {
            let (now, was) = ((now >> s) & 0xFF, (was >> s) & 0xFF);
            assert!(now >= was, "a channel went from {was} to {now}");
            brighter += (now > was) as usize;
        }
    }
    assert!(brighter > 0, "the ember should still show against the ball's rim");
}

#[test]
fn sprites_are_drawn_far_to_near() {
    // Two enemies on the same bearing: the near one must win the overlap.
    let mut g = corridor();
    put_enemy(&mut g, 0, 9.0, 8.0, EN_GRUNT); // far, listed first
    put_enemy(&mut g, 1, 5.0, 8.0, EN_BARON); // near, listed second
    g.render_frame();
    let both = g.pixels.clone();

    let mut g2 = corridor();
    put_enemy(&mut g2, 0, 5.0, 8.0, EN_BARON); // near one alone
    g2.render_frame();

    // The near sprite covers the far one, so the centre column should match the
    // near-only frame.
    let x = SCREEN_W / 2;
    let col_both: Vec<u32> = (SCREEN_H / 2 - 30..SCREEN_H / 2).map(|y| both[y * SCREEN_W + x]).collect();
    let col_near: Vec<u32> =
        (SCREEN_H / 2 - 30..SCREEN_H / 2).map(|y| g2.pixels[y * SCREEN_W + x]).collect();
    assert_eq!(col_both, col_near, "the nearer sprite should be on top");
}

#[test]
fn a_crowded_scene_renders_every_sprite_class_at_once() {
    let mut g = corridor();
    for (i, kind) in [EN_GRUNT, EN_IMP, EN_WRAITH, EN_BARON].iter().enumerate() {
        put_enemy(&mut g, i, 5.0 + i as f64 * 1.5, 8.0 + (i as f64 - 1.5) * 0.4, *kind);
    }
    for (i, kind) in [PU_HEALTH, PU_AMMO, PU_SHOTGUN, PU_RIFLE].iter().enumerate() {
        put_pickup(&mut g, i, 6.0 + i as f64, 7.2, *kind);
    }
    put_barrel(&mut g, 0, 7.0, 8.8);
    g.spawn_fireball(9.0, 8.0, 2.5, 8.0, 0.0, 3.0, 12);
    for i in 0..10 {
        g.spawn_particle(6.0 + i as f64 * 0.2, 8.0, 0.0, 0.0, 1.0, 0x00FF_A040);
    }
    g.render_frame();
    assert!(any_pixel_drawn(&g));
}

#[test]
fn a_sprite_glides_instead_of_stepping_whole_pixels() {
    // Slide an enemy sideways a fraction of a pixel at a time. Its drawn
    // mass should follow every step; a box snapped to whole pixels instead
    // sits still for several steps and then jumps.
    use crate::render::STAGE_ALL;
    let mut g = new_game();
    g.set_scale(2);
    g.load_level(0);
    g.show_intro = false;
    for e in g.enemies.iter_mut() {
        e.alive = false;
    }
    g.player.x = 1.5;
    g.player.y = 1.5;
    g.player.angle = 0.0;
    g.update_lighting();
    g.render_view(STAGE_ALL);
    let empty = g.pixels.clone();
    g.enemies[0].kind = EN_GRUNT;
    g.enemies[0].alive = true;
    g.enemies[0].hp = EN_HP[EN_GRUNT as usize];
    g.enemies[0].x = 4.5;
    let centroid = |g: &mut Game, y: f64| {
        g.enemies[0].y = y;
        g.render_view(STAGE_ALL);
        let (mut sum, mut mass) = (0.0, 0.0);
        for (i, (&a, &b)) in g.pixels.iter().zip(&empty).enumerate() {
            let d: f64 = [16, 8, 0].iter().map(|s| (((a >> s) & 0xFF) as f64 - ((b >> s) & 0xFF) as f64).abs()).sum();
            sum += (i % g.fb_w) as f64 * d;
            mass += d;
        }
        assert!(mass > 0.0, "the enemy should be in view");
        sum / mass
    };
    // At 3 units a pixel at 2x is about 0.0027 world units across, so each
    // step is well under a pixel.
    let step = 0.0012;
    let mut prev = centroid(&mut g, 1.5);
    let mut moves = Vec::new();
    for i in 1..=24 {
        let c = centroid(&mut g, 1.5 + i as f64 * step);
        moves.push(c - prev);
        prev = c;
    }
    let mean = moves.iter().sum::<f64>() / moves.len() as f64;
    assert!(mean > 0.2, "the sprite should follow the enemy ({mean:.3} px a step)");
    for (i, m) in moves.iter().enumerate() {
        assert!((m / mean - 1.0).abs() < 0.3, "step {}: moved {m:.3} px against {mean:.3} on average", i + 1);
    }
}

/// Columns where the frame changes when `g` loses its particles.
fn particle_columns(g: &mut Game) -> Vec<usize> {
    g.render_frame();
    let with = g.pixels.clone();
    g.parts = [Default::default(); MAX_PARTICLES];
    g.render_frame();
    (0..SCREEN_W).filter(|&x| (0..SCREEN_H).any(|y| with[y * SCREEN_W + x] != g.pixels[y * SCREEN_W + x])).collect()
}

#[test]
fn a_particle_behind_an_enemy_is_hidden_by_it() {
    // Particles used to be drawn after every sprite, whatever their distance.
    let mut g = corridor();
    put_enemy(&mut g, 0, 4.5, 8.0, EN_BARON);
    g.render_frame();
    let alone = g.pixels.clone();
    g.spawn_particle(9.0, 8.0, 0.0, 0.0, 1.0, 0x0000_FF00);
    g.render_frame();
    let mid = SCREEN_H / 2 * SCREEN_W + SCREEN_W / 2;
    assert_eq!(g.pixels[mid], alone[mid], "the baron stands in front of it");

    // The same particle in front of the baron does show.
    g.parts[0].x = 3.5;
    g.render_frame();
    assert_ne!(g.pixels[mid], alone[mid]);
}

#[test]
fn a_wall_clips_a_particle_column_by_column() {
    // A particle half behind a wall corner: only the open half may show. It
    // used to be all or nothing, going by its centre column.
    let mut g = corridor();
    for y in 0..8 {
        g.cur_map[y][5] = b'#';
    }
    g.spawn_particle(7.0, 8.0, 0.0, 0.0, 1.0, 0x0000_FF00);
    g.render_frame();
    let (cx, depth, _) = g.project(7.0, 8.0).unwrap();
    let hidden: Vec<bool> = g.depth.iter().map(|&d| depth >= d).collect();
    let near = cx as usize - 5..cx as usize + 5;
    assert!(near.clone().any(|x| hidden[x]) && near.clone().any(|x| !hidden[x]), "the corner cuts the disc");
    let cols = particle_columns(&mut g);
    assert!(!cols.is_empty(), "the open half shows");
    assert!(cols.iter().all(|&x| !hidden[x]), "none of it is drawn over the wall");
}

#[test]
fn a_particle_in_your_face_stays_small() {
    let mut g = corridor();
    g.spawn_particle(g.player.x + 0.15, 8.0, 0.0, 0.0, 1.0, 0x0000_FF00);
    let n = particle_columns(&mut g).len();
    assert!((1..=70).contains(&n), "{n} columns wide");
}

#[test]
fn a_raster_span_holds_everything_drawn_in_its_column() {
    // Blits skip whatever lies outside a column's span, so a texel left out
    // of it would vanish from the screen; a span too long only costs time.
    use crate::sprites::{bank, Raster, EMPTY_SPAN, SPR};
    let (mut empty, mut bounded, mut open) = (0, 0, 0);
    let mut check = |r: &Raster| {
        assert_eq!(r.spans.len(), r.levels.len());
        for (l, (texels, spans)) in r.levels.iter().zip(&r.spans).enumerate() {
            let n = SPR >> l;
            assert_eq!(spans.len(), n);
            for (x, &(first, end)) in spans.iter().enumerate() {
                let drawn: Vec<i32> = (0..n).filter(|y| texels[y * n + x] != 0).map(|y| y as i32).collect();
                let (Some(&a), Some(&b)) = (drawn.first(), drawn.last()) else {
                    assert_eq!((first, end), EMPTY_SPAN);
                    empty += 1;
                    continue;
                };
                // Drawing that runs off the raster carries on past its edge.
                assert_eq!(first, if a == 0 { i32::MIN } else { a });
                assert_eq!(end, if b == n as i32 - 1 { i32::MAX } else { b });
                if a > 0 { bounded += 1 } else { open += 1 }
            }
        }
    };
    let b = bank();
    b.enemies.iter().flatten().chain(&b.pickups).chain([&b.barrel]).chain(b.decor.iter().flatten()).for_each(&mut check);
    assert!(empty > 0 && bounded > 0 && open > 0, "want every sort of column ({empty}, {bounded}, {open})");
}

/// Pixel `(x, y)` of a blit worked out on its own: a plain bilinear fetch laid
/// over `dst` by its coverage, knowing nothing of spans or its neighbours.
fn blit_pixel(item: &crate::sprites::Item, x: usize, y: usize, dst: u32) -> u32 {
    let crate::sprites::Item::Blit { tex, size, x0, y0, w, h, lit, flash, alpha, .. } = *item else {
        panic!("not a blit");
    };
    let cover = |p: usize, a: f64, len: f64| ((p as f64 + 1.0).min(a + len) - (p as f64).max(a)).clamp(0.0, 1.0);
    let alpha = alpha as f64 / 256.0 * cover(x, x0, w) * cover(y, y0, h);
    let at = |p: usize, a: f64, len: f64| (p as f64 + 0.5 - a) * size as f64 / len - 0.5;
    let (u, v) = (at(x, x0, w), at(y, y0, h));
    let texel = |dx: f64, dy: f64, sh: u32| {
        let i = |c: f64| (c as i64).clamp(0, size as i64 - 1) as usize;
        ((tex[i(v.floor() + dy) * size + i(u.floor() + dx)] >> sh) & 0xFF) as f64
    };
    let fetch = |sh: u32| {
        let (wu, wv) = (u - u.floor(), v - v.floor());
        let across = |dy: f64| texel(0.0, dy, sh) * (1.0 - wu) + texel(1.0, dy, sh) * wu;
        across(0.0) * (1.0 - wv) + across(1.0) * wv
    };
    let a = fetch(24) * alpha;
    let mut out = 0;
    for (c, sh) in [16, 8, 0].into_iter().enumerate() {
        let src = match (flash, c) {
            (true, 0) => a,
            (true, _) => a * 240.0 / 255.0,
            (false, _) => fetch(sh) * lit.k[c] as f64 / 256.0 * alpha + a * lit.add[c] as f64 / 256.0,
        };
        out |= ((src + ((dst >> sh) & 0xFF) as f64 * (1.0 - a / 255.0)).min(255.0) as u32) << sh;
    }
    out
}

#[test]
fn a_blit_draws_what_blending_every_pixel_of_its_box_would() {
    // From filling the screen (many rows to a texel) to a few pixels tall,
    // with and without the hit flash, and see-through in the wraith's case.
    use crate::render::{STAGE_ALL, STAGE_FLATS, STAGE_WALLS};
    use crate::sprites::Item;
    let mut drawn = 0;
    for (i, dist) in [0.45, 0.8, 1.3, 2.7, 6.1, 11.3].into_iter().enumerate() {
        for kind in [EN_GRUNT, EN_IMP, EN_WRAITH, EN_BARON] {
            let mut g = corridor();
            g.set_scale(2);
            g.threads = 2;
            g.update_lighting();
            g.env.decor.clear(); // the enemy alone
            g.render_view(STAGE_WALLS | STAGE_FLATS);
            let behind = g.pixels.clone();
            put_enemy(&mut g, 0, 2.5 + dist, 8.0 + 0.137 * dist, kind);
            g.enemies[0].hit_flash = (i % 2) as f64;
            let items = g.sprite_items();
            let [Item::Shadow { feet, ry, .. }, blit @ Item::Blit { x0, y0, w, .. }] = &items[..] else {
                panic!("an enemy is a shadow and a blit");
            };
            g.render_view(STAGE_ALL);
            // Every pixel of the box, down to where the shadow starts.
            let rows = y0.max(0.0) as usize..(feet - ry).min((g.fb_h - 200) as f64) as usize;
            for y in rows {
                for x in x0.max(0.0) as usize..((x0 + w).ceil() as usize).min(g.fb_w) {
                    let p = y * g.fb_w + x;
                    let (got, want) = (g.pixels[p], blit_pixel(blit, x, y, behind[p]));
                    let off = [16, 8, 0].map(|sh| ((got >> sh) & 0xFF).abs_diff((want >> sh) & 0xFF));
                    assert!(off.iter().all(|&d| d <= 4), "kind {kind} at {dist}, pixel ({x}, {y}): {got:06x}, want {want:06x}");
                    drawn += (got != behind[p]) as usize;
                }
            }
        }
    }
    assert!(drawn > 100_000, "only {drawn} pixels drawn");
}
