//! Resolve a clear, supported standing position before calling Pumpkin's teleport API.

use std::collections::HashMap;

pub type Position = (f64, f64, f64);
pub type Cell = (i32, i32, i32);
pub const HORIZONTAL_RADIUS: i32 = 3;
const VERTICAL_RADIUS: f64 = 8.0;
const HALF_WIDTH: f64 = 0.30;
const HEIGHT: f64 = 1.80;
const EPS: f64 = 0.000_01;

#[derive(Clone, Copy)]
pub struct Aabb {
    pub min: Position,
    pub max: Position,
}
impl Aabb {
    fn intersects(&self, other: &Self) -> bool {
        self.min.0 < other.max.0 - EPS
            && self.max.0 > other.min.0 + EPS
            && self.min.1 < other.max.1 - EPS
            && self.max.1 > other.min.1 + EPS
            && self.min.2 < other.max.2 - EPS
            && self.max.2 > other.min.2 + EPS
    }
}

pub struct Tile {
    pub shapes: Vec<Aabb>,
    pub hazardous: bool,
}

pub fn dangerous(name: &str) -> bool {
    matches!(
        name.strip_prefix("minecraft:").unwrap_or(name),
        "water"
            | "lava"
            | "bubble_column"
            | "fire"
            | "soul_fire"
            | "magma_block"
            | "cactus"
            | "sweet_berry_bush"
            | "wither_rose"
            | "powder_snow"
            | "pointed_dripstone"
            | "cobweb"
            | "campfire"
            | "soul_campfire"
            | "nether_portal"
            | "end_portal"
            | "end_gateway"
    )
}

fn clear(
    (x, y, z): Position,
    bottom: i32,
    top: i32,
    terrain: &mut Terrain<impl FnMut(Cell) -> Option<Tile>>,
) -> bool {
    let body = Aabb {
        min: (x - HALF_WIDTH, y, z - HALF_WIDTH),
        max: (x + HALF_WIDTH, y + HEIGHT, z + HALF_WIDTH),
    };
    if y < f64::from(bottom) || body.max.1 > f64::from(top) {
        return false;
    }
    // Shapes such as fences can protrude from their original block cell.
    let (min_x, max_x) = (body.min.0.floor() as i32, body.max.0.floor() as i32);
    let (min_z, max_z) = (body.min.2.floor() as i32, body.max.2.floor() as i32);
    let (min_y, max_y) = (
        (y.floor() as i32 - 1).max(bottom),
        (body.max.1.floor() as i32).min(top - 1),
    );
    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let Some(block) = terrain.tile((bx, by, bz)) else {
                    return false;
                };
                let cell_box = Aabb {
                    min: (bx.into(), by.into(), bz.into()),
                    max: (
                        f64::from(bx) + 1.0,
                        f64::from(by) + 1.0,
                        f64::from(bz) + 1.0,
                    ),
                };
                if block.hazardous && cell_box.intersects(&body)
                    || block.shapes.iter().any(|shape| shape.intersects(&body))
                {
                    return false;
                }
            }
        }
    }
    true
}

struct Terrain<F> {
    cache: HashMap<Cell, Option<Tile>>,
    read: F,
}
impl<F: FnMut(Cell) -> Option<Tile>> Terrain<F> {
    fn tile(&mut self, cell: Cell) -> Option<&Tile> {
        self.cache
            .entry(cell)
            .or_insert_with(|| (self.read)(cell))
            .as_ref()
    }
}

pub fn find(
    target: Position,
    bottom: i32,
    top: i32,
    in_border: impl Fn(f64, f64) -> bool,
    read: impl FnMut(Cell) -> Option<Tile>,
) -> Option<Position> {
    let (x, y, z) = target;
    if [x, y, z].into_iter().any(|value| !value.is_finite())
        || x.abs() > 30_000_000.0
        || z.abs() > 30_000_000.0
        || y < f64::from(bottom) - VERTICAL_RADIUS
        || y > f64::from(top) + VERTICAL_RADIUS
    {
        return None;
    }
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    let mut terrain = Terrain {
        cache: HashMap::new(),
        read,
    };
    let within_border = |cx: f64, cz: f64| {
        [-HALF_WIDTH, HALF_WIDTH].into_iter().all(|dx| {
            [-HALF_WIDTH, HALF_WIDTH]
                .into_iter()
                .all(|dz| in_border(cx + dx, cz + dz))
        })
    };
    if within_border(x, z) {
        let support = ((y.floor() as i32 - 2).max(bottom)..=(y.floor() as i32).min(top - 1))
            .find_map(|by| {
                let block = terrain.tile((bx, by, bz))?;
                if block.hazardous {
                    return None;
                }
                block
                    .shapes
                    .iter()
                    .find(|shape| {
                        (shape.max.1 - y).abs() <= EPS
                            && x > shape.min.0 + EPS
                            && x < shape.max.0 - EPS
                            && z > shape.min.2 + EPS
                            && z < shape.max.2 - EPS
                    })
                    .map(|shape| shape.max.1)
            });
        if let Some(feet) = support {
            let exact = (x, feet, z);
            if clear(exact, bottom, top, &mut terrain) {
                return Some(exact);
            }
        }
    }
    let mut candidates = Vec::new();
    let mut columns = vec![(x, z)];
    for dx in -HORIZONTAL_RADIUS..=HORIZONTAL_RADIUS {
        for dz in -HORIZONTAL_RADIUS..=HORIZONTAL_RADIUS {
            if dx * dx + dz * dz > HORIZONTAL_RADIUS * HORIZONTAL_RADIUS {
                continue;
            }
            let candidate = (f64::from(bx + dx) + 0.5, f64::from(bz + dz) + 0.5);
            if candidate != (x, z) {
                columns.push(candidate);
            }
        }
    }
    let low = (((y - VERTICAL_RADIUS).floor() as i32) - 2).max(bottom);
    let high = ((y + VERTICAL_RADIUS).floor() as i32).min(top - 1);
    for (cx, cz) in columns {
        if !within_border(cx, cz) {
            continue;
        }
        for by in low..=high {
            let Some(block) = terrain.tile((cx.floor() as i32, by, cz.floor() as i32)) else {
                continue;
            };
            if block.hazardous {
                continue;
            }
            for shape in &block.shapes {
                let feet = shape.max.1;
                if (feet - y).abs() <= VERTICAL_RADIUS
                    && cx > shape.min.0 + EPS
                    && cx < shape.max.0 - EPS
                    && cz > shape.min.2 + EPS
                    && cz < shape.max.2 - EPS
                {
                    let horizontal = (cx - x).powi(2) + (cz - z).powi(2);
                    candidates.push((horizontal + (feet - y).powi(2), horizontal, (cx, feet, cz)));
                }
            }
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    candidates.dedup_by(|a, b| a.2 == b.2);
    candidates
        .into_iter()
        .map(|(_, _, pos)| pos)
        .find(|p| clear(*p, bottom, top, &mut terrain))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn box_at((x, y, z): Cell, height: f64) -> Aabb {
        let (x, y, z) = (f64::from(x), f64::from(y), f64::from(z));
        Aabb {
            min: (x, y, z),
            max: (x + 1.0, y + height, z + 1.0),
        }
    }
    fn tile(cell: Cell, height: f64, hazardous: bool) -> Tile {
        Tile {
            shapes: if height > 0.0 {
                vec![box_at(cell, height)]
            } else {
                vec![]
            },
            hazardous,
        }
    }
    #[test]
    fn preserves_clear_position_and_uses_slab_height() {
        let search = |(x, y, z)| {
            find(
                (x, y, z),
                -64,
                320,
                |_, _| true,
                |cell| Some(tile(cell, if cell.1 == 63 { 0.5 } else { 0.0 }, false)),
            )
        };
        assert_eq!(search((0.4, 63.5, -0.45)), Some((0.4, 63.5, -0.45)));
        assert_eq!(search((0.4, 63.0, -0.45)), Some((0.4, 63.5, -0.45)));
    }
    #[test]
    fn avoids_walls_low_ceilings_hazards_and_unloaded_cells() {
        let landed = find(
            (0.95, 64.0, 0.5),
            -64,
            320,
            |_, _| true,
            |cell| {
                let (x, y, z) = cell;
                if x < 0 {
                    return None;
                }
                let fire = x == 2 && y == 64 && z == 0;
                let too_low = x == 0 && y == 65 && z == 0;
                let side_wall = x == 1 && y == 64 && z == 0;
                Some(tile(
                    cell,
                    if y == 63 || too_low || side_wall {
                        1.0
                    } else {
                        0.0
                    },
                    fire,
                ))
            },
        )
        .unwrap();
        assert_ne!(landed, (0.95, 64.0, 0.5));
        assert!(landed.0 >= 0.30);
        assert!(
            find(
                (0.5, 64.0, 0.5),
                -64,
                320,
                |_, _| true,
                |cell| Some(tile(
                    cell,
                    if cell.1 == 63 { 1.0 } else { 0.0 },
                    cell.1 == 64
                ))
            )
            .is_none()
        );
        assert!(find((0.5, 64.0, 0.5), -64, 320, |_, _| true, |_| None).is_none());
    }
}
