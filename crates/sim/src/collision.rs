// SPDX-License-Identifier: MIT
//! Géométrie de collision d'une carte : des triangles dans le repère de la
//! carte, et une hiérarchie de boîtes englobantes (BVH) pour ne tester que
//! les triangles proches.
//!
//! Le fichier (`collision.bin` dans le paquet de la carte) ne contient que
//! les sommets et les triangles ; la hiérarchie est reconstruite au
//! chargement, par un algorithme déterministe : client et serveur obtiennent
//! exactement la même, donc les mêmes résultats de requête.
//!
//! Format (petit-boutiste) :
//!
//! | Champ | Type |
//! | --- | --- |
//! | magie | `b"PCOL"` |
//! | version | `u32` = 2 |
//! | sommets | `u32` |
//! | triangles | `u32` |
//! | positions | `[f32; 3]` × sommets |
//! | indices | `[u32; 3]` × triangles |
//! | règles | `u8` × triangles (voir [`flags`]) |
//!
//! La version 1, sans règles, est encore lue (toutes les règles à 0).

/// Version du format de fichier.
pub const FORMAT_VERSION: u32 = 2;

/// Règles d'un triangle, venues des volumes de collision du jeu (surfaces
/// invisibles étiquetées « Player Only », « No Walk »…).
pub mod flags {
    /// On ne peut pas s'y tenir debout, quelle que soit la pente : on glisse.
    pub const NO_WALK: u8 = 1;
    /// Ne bloque que les joueurs (les tirs passent).
    pub const PLAYER_ONLY: u8 = 2;
    /// Le grappin ne s'y accroche pas. Pas encore utilisé.
    pub const NO_GRAPPLE: u8 = 4;
    /// Toutes les règles connues.
    pub const ALL: u8 = NO_WALK | PLAYER_ONLY | NO_GRAPPLE;
}
/// Garde-fous contre un fichier corrompu.
pub const MAX_VERTICES: usize = 16_000_000;
pub const MAX_TRIANGLES: usize = 16_000_000;
/// Hauteur libre exigée au-dessus d'un sol d'apparition, en mètres.
pub const SPAWN_CLEARANCE: f32 = 2.2;
/// Triangles au plus par feuille de la hiérarchie.
const LEAF_SIZE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    const EMPTY: Self = Self {
        min: [f32::INFINITY; 3],
        max: [f32::NEG_INFINITY; 3],
    };

    fn grow(&mut self, p: [f32; 3]) {
        self.min = [0, 1, 2].map(|k| self.min[k].min(p[k]));
        self.max = [0, 1, 2].map(|k| self.max[k].max(p[k]));
    }

    /// Paramètres d'entrée et de sortie du rayon dans la boîte, si elle est
    /// touchée entre 0 et `max`.
    fn ray(&self, origin: [f32; 3], inverse: [f32; 3], max: f32) -> Option<f32> {
        let (mut near, mut far) = (0.0f32, max);
        for axis in 0..3 {
            if !inverse[axis].is_finite() {
                // Rayon parallèle à cet axe : il faut être dans la tranche.
                if origin[axis] < self.min[axis] || origin[axis] > self.max[axis] {
                    return None;
                }
                continue;
            }
            let a = (self.min[axis] - origin[axis]) * inverse[axis];
            let b = (self.max[axis] - origin[axis]) * inverse[axis];
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            if lo > near {
                near = lo;
            }
            if hi < far {
                far = hi;
            }
            if near > far {
                return None;
            }
        }
        Some(near)
    }
}

/// Nœud de la hiérarchie : feuille (`count > 0`, triangles
/// `first..first + count` de `order`) ou nœud interne (enfants `first` et
/// `first + 1`).
#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Aabb,
    first: u32,
    count: u32,
}

/// Point de contact d'un rayon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// Distance le long du rayon (direction normalisée : en mètres).
    pub distance: f32,
    /// Normale du triangle, normalisée, tournée vers l'origine du rayon.
    pub normal: [f32; 3],
    pub triangle: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CollisionError {
    NotCollision,
    Version(u32),
    Truncated,
    TooLarge,
    BadIndex(u32),
}

impl std::fmt::Display for CollisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotCollision => write!(f, "pas un fichier de collision (PCOL)"),
            Self::Version(v) => write!(f, "version de collision {v} non prise en charge"),
            Self::Truncated => write!(f, "fichier de collision tronqué"),
            Self::TooLarge => write!(f, "fichier de collision trop gros"),
            Self::BadIndex(i) => write!(f, "indice de sommet {i} hors limites"),
        }
    }
}

impl std::error::Error for CollisionError {}

/// Triangles de collision et leur hiérarchie.
#[derive(Clone, Debug)]
pub struct CollisionMesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    /// Règles de chaque triangle ([`flags`]).
    flags: Vec<u8>,
    /// Triangles réordonnés par feuille.
    order: Vec<u32>,
    nodes: Vec<Node>,
}

impl CollisionMesh {
    /// Construit la hiérarchie. Les triangles dégénérés (aire nulle) ou qui
    /// citent un sommet absent sont ignorés.
    pub fn new(vertices: Vec<[f32; 3]>, triangles: Vec<[u32; 3]>) -> Self {
        let flags = vec![0; triangles.len()];
        Self::with_flags(vertices, triangles, flags)
    }

    /// Comme [`CollisionMesh::new`], avec les règles de chaque triangle
    /// (`flags[i]` pour `triangles[i]` ; manquantes : 0, bits inconnus
    /// ignorés).
    pub fn with_flags(vertices: Vec<[f32; 3]>, triangles: Vec<[u32; 3]>, flags: Vec<u8>) -> Self {
        let (triangles, flags): (Vec<[u32; 3]>, Vec<u8>) = triangles
            .into_iter()
            .zip(flags.into_iter().chain(std::iter::repeat(0)))
            .filter(|(t, _)| t.iter().all(|i| (*i as usize) < vertices.len()))
            .filter(|(t, _)| {
                let [a, b, c] = t.map(|i| vertices[i as usize]);
                length(cross(sub(b, a), sub(c, a))) > 1e-12
            })
            .map(|(t, f)| (t, f & flags::ALL))
            .unzip();
        let mut mesh = Self {
            vertices,
            triangles,
            flags,
            order: Vec::new(),
            nodes: Vec::new(),
        };
        mesh.build();
        mesh
    }

    pub fn vertices(&self) -> &[[f32; 3]] {
        &self.vertices
    }

    pub fn triangles(&self) -> &[[u32; 3]] {
        &self.triangles
    }

    /// Règles de chaque triangle, dans l'ordre de [`CollisionMesh::triangles`].
    pub fn flags(&self) -> &[u8] {
        &self.flags
    }

    /// Peut-on se tenir debout là où le rayon a touché : pente assez douce
    /// (`min_up` : composante verticale minimale de la normale) et pas de
    /// règle [`flags::NO_WALK`].
    pub fn walkable(&self, hit: &RayHit, min_up: f32) -> bool {
        hit.normal[1] >= min_up && self.flags[hit.triangle as usize] & flags::NO_WALK == 0
    }

    /// Boîte englobante de toute la géométrie.
    pub fn bounds(&self) -> Option<Aabb> {
        self.nodes.first().map(|n| n.bounds)
    }

    /// Profondeur de la hiérarchie (pour le journal et les tests).
    pub fn depth(&self) -> usize {
        fn walk(nodes: &[Node], index: usize) -> usize {
            let node = nodes[index];
            if node.count > 0 {
                1
            } else {
                1 + walk(nodes, node.first as usize).max(walk(nodes, node.first as usize + 1))
            }
        }
        if self.nodes.is_empty() {
            0
        } else {
            walk(&self.nodes, 0)
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.vertices.len() * 12 + self.triangles.len() * 13);
        out.extend_from_slice(b"PCOL");
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.vertices.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.triangles.len() as u32).to_le_bytes());
        for v in &self.vertices {
            for c in v {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        for t in &self.triangles {
            for i in t {
                out.extend_from_slice(&i.to_le_bytes());
            }
        }
        out.extend_from_slice(&self.flags);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CollisionError> {
        if bytes.len() < 16 || &bytes[..4] != b"PCOL" {
            return Err(CollisionError::NotCollision);
        }
        let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().expect("4 octets"));
        let version = word(4);
        if !(1..=FORMAT_VERSION).contains(&version) {
            return Err(CollisionError::Version(version));
        }
        let (vertices, triangles) = (word(8) as usize, word(12) as usize);
        if vertices > MAX_VERTICES || triangles > MAX_TRIANGLES {
            return Err(CollisionError::TooLarge);
        }
        let flag_bytes = if version >= 2 { triangles } else { 0 };
        if bytes.len() != 16 + vertices * 12 + triangles * 12 + flag_bytes {
            return Err(CollisionError::Truncated);
        }
        let float = |i: usize| f32::from_le_bytes(bytes[i..i + 4].try_into().expect("4 octets"));
        let positions = (0..vertices)
            .map(|v| {
                let at = 16 + v * 12;
                [float(at), float(at + 4), float(at + 8)]
            })
            .collect();
        let base = 16 + vertices * 12;
        let mut indices = Vec::with_capacity(triangles);
        for t in 0..triangles {
            let at = base + t * 12;
            let tri = [word(at), word(at + 4), word(at + 8)];
            if let Some(bad) = tri.iter().find(|i| **i as usize >= vertices) {
                return Err(CollisionError::BadIndex(*bad));
            }
            indices.push(tri);
        }
        let start = base + triangles * 12;
        let flags = bytes[start..start + flag_bytes].to_vec();
        Ok(Self::with_flags(positions, indices, flags))
    }

    fn corners(&self, triangle: u32) -> [[f32; 3]; 3] {
        self.triangles[triangle as usize].map(|i| self.vertices[i as usize])
    }

    fn build(&mut self) {
        let count = self.triangles.len();
        self.order = (0..count as u32).collect();
        self.nodes.clear();
        if count == 0 {
            return;
        }
        let centroids: Vec<[f32; 3]> = (0..count as u32)
            .map(|t| {
                let [a, b, c] = self.corners(t);
                [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0)
            })
            .collect();
        self.nodes.push(Node {
            bounds: Aabb::EMPTY,
            first: 0,
            count: count as u32,
        });
        // Découpe en largeur d'abord, sans récursion (pas de débordement de
        // pile sur une grande carte).
        let mut pending = vec![0usize];
        while let Some(index) = pending.pop() {
            let Node { first, count, .. } = self.nodes[index];
            let range = first as usize..(first + count) as usize;
            let mut bounds = Aabb::EMPTY;
            let mut centers = Aabb::EMPTY;
            for &t in &self.order[range.clone()] {
                for p in self.corners(t) {
                    bounds.grow(p);
                }
                centers.grow(centroids[t as usize]);
            }
            self.nodes[index].bounds = bounds;
            if range.len() <= LEAF_SIZE {
                continue;
            }
            // Axe le plus long des centres ; découpe à la médiane, ordre
            // stable (déterministe) à égalité.
            let extent = [0, 1, 2].map(|k| centers.max[k] - centers.min[k]);
            let axis = (0..3)
                .max_by(|a, b| extent[*a].total_cmp(&extent[*b]))
                .unwrap_or(0);
            self.order[range.clone()].sort_by(|a, b| {
                centroids[*a as usize][axis]
                    .total_cmp(&centroids[*b as usize][axis])
                    .then(a.cmp(b))
            });
            let half = range.len() / 2;
            let left = self.nodes.len();
            self.nodes.push(Node {
                bounds: Aabb::EMPTY,
                first,
                count: half as u32,
            });
            self.nodes.push(Node {
                bounds: Aabb::EMPTY,
                first: first + half as u32,
                count: (range.len() - half) as u32,
            });
            self.nodes[index].first = left as u32;
            self.nodes[index].count = 0;
            pending.push(left);
            pending.push(left + 1);
        }
    }

    /// Visite les triangles dont la boîte croise le rayon, du plus proche au
    /// plus lointain (approximativement), jusqu'à `max`.
    pub fn raycast(&self, origin: [f32; 3], direction: [f32; 3], max: f32) -> Option<RayHit> {
        self.raycast_past(origin, direction, max, 0)
    }

    /// Comme [`Self::raycast`], à travers les triangles qui portent une des
    /// règles `ignored` ([`flags`]).
    pub fn raycast_past(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
        max: f32,
        ignored: u8,
    ) -> Option<RayHit> {
        let len = length(direction);
        if self.nodes.is_empty() || len <= 0.0 || !len.is_finite() {
            return None;
        }
        let dir = scale(direction, 1.0 / len);
        let inverse = dir.map(|d| 1.0 / d);
        let mut best: Option<RayHit> = None;
        let mut limit = max;
        // Nœuds à visiter et distance d'entrée dans leur boîte.
        let mut stack = vec![(0usize, 0.0f32)];
        while let Some((index, near)) = stack.pop() {
            let node = self.nodes[index];
            if near > limit {
                continue;
            }
            if node.count > 0 {
                for &t in &self.order[node.first as usize..(node.first + node.count) as usize] {
                    let [a, b, c] = self.corners(t);
                    if let Some(distance) = ray_triangle(origin, dir, a, b, c)
                        && distance <= limit
                        && (ignored == 0 || self.flags[t as usize] & ignored == 0)
                        && best.is_none_or(|h| {
                            distance < h.distance || (distance == h.distance && t < h.triangle)
                        })
                    {
                        let mut normal = normalize(cross(sub(b, a), sub(c, a)));
                        if dot(normal, dir) > 0.0 {
                            normal = scale(normal, -1.0);
                        }
                        limit = distance;
                        best = Some(RayHit {
                            distance,
                            normal,
                            triangle: t,
                        });
                    }
                }
            } else {
                let first = node.first as usize;
                let enter = |i: usize| Some((i, self.nodes[i].bounds.ray(origin, inverse, limit)?));
                // Le plus proche en dernier, donc visité d'abord : ce qu'il
                // touche écarte souvent l'autre.
                let (a, b) = (enter(first), enter(first + 1));
                let swap = a.zip(b).is_some_and(|(a, b)| a.1 < b.1);
                let (far, close) = if swap { (b, a) } else { (a, b) };
                stack.extend(far);
                stack.extend(close);
            }
        }
        best
    }

    /// Vrai si quelque chose coupe le rayon avant `max` : plus rapide que
    /// [`Self::raycast`], qui cherche le plus proche.
    pub fn blocked(&self, origin: [f32; 3], direction: [f32; 3], max: f32) -> bool {
        let len = length(direction);
        if self.nodes.is_empty() || len <= 0.0 || !len.is_finite() {
            return false;
        }
        let dir = scale(direction, 1.0 / len);
        let inverse = dir.map(|d| 1.0 / d);
        let mut stack = vec![0usize];
        while let Some(index) = stack.pop() {
            let node = self.nodes[index];
            if node.bounds.ray(origin, inverse, max).is_none() {
                continue;
            }
            let first = node.first as usize;
            if node.count == 0 {
                stack.extend([first, first + 1]);
                continue;
            }
            for &t in &self.order[first..first + node.count as usize] {
                let [a, b, c] = self.corners(t);
                if ray_triangle(origin, dir, a, b, c).is_some_and(|d| d <= max) {
                    return true;
                }
            }
        }
        false
    }

    /// Appelle `visit` avec les trois sommets de chaque triangle dont la
    /// boîte croise `area`, dans un ordre fixe (celui de la hiérarchie).
    pub fn for_each_near(&self, area: Aabb, mut visit: impl FnMut([[f32; 3]; 3])) {
        let mut stack = if self.nodes.is_empty() {
            vec![]
        } else {
            vec![0usize]
        };
        while let Some(index) = stack.pop() {
            let node = self.nodes[index];
            let b = node.bounds;
            if (0..3).any(|k| area.max[k] < b.min[k] || area.min[k] > b.max[k]) {
                continue;
            }
            if node.count > 0 {
                for &t in &self.order[node.first as usize..(node.first + node.count) as usize] {
                    visit(self.corners(t));
                }
            } else {
                // Enfant droit empilé d'abord : le gauche est visité avant.
                stack.push(node.first as usize + 1);
                stack.push(node.first as usize);
            }
        }
    }

    /// Hauteurs de tous les triangles traversés par la verticale `(x, z)`,
    /// de bas en haut, avec l'orientation de leur face (`true` : vers le
    /// haut, d'après le sens trigonométrique des sommets).
    pub fn vertical_hits(&self, x: f32, z: f32) -> Vec<(f32, bool)> {
        self.vertical_hits_with_flags(x, z)
            .into_iter()
            .map(|(y, up, _)| (y, up))
            .collect()
    }

    /// Comme [`CollisionMesh::vertical_hits`], avec les règles du triangle.
    pub fn vertical_hits_with_flags(&self, x: f32, z: f32) -> Vec<(f32, bool, u8)> {
        let mut hits = Vec::new();
        let mut stack = if self.nodes.is_empty() {
            vec![]
        } else {
            vec![0usize]
        };
        while let Some(index) = stack.pop() {
            let node = self.nodes[index];
            let b = node.bounds;
            if x < b.min[0] || x > b.max[0] || z < b.min[2] || z > b.max[2] {
                continue;
            }
            if node.count > 0 {
                for &t in &self.order[node.first as usize..(node.first + node.count) as usize] {
                    let [a, b, c] = self.corners(t);
                    if let Some(y) = vertical_hit(a, b, c, x, z) {
                        hits.push((
                            y,
                            cross(sub(b, a), sub(c, a))[1] > 0.0,
                            self.flags[t as usize],
                        ));
                    }
                }
            } else {
                stack.push(node.first as usize);
                stack.push(node.first as usize + 1);
            }
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)));
        hits
    }

    /// Hauteur du sol où apparaître à la verticale de `(x, z)`, parmi les
    /// surfaces tournées vers le haut, où l'on peut se tenir (pas
    /// [`flags::NO_WALK`]) et qui laissent au moins `clearance` mètres libres :
    /// le plus haut sol sous un plafond (l'intérieur d'un bâtiment plutôt
    /// que son toit), sinon le plus haut sol à l'air libre. Même règle que
    /// le client pour une carte affichée ; ici sur la géométrie de collision,
    /// que client et serveur partagent.
    pub fn spawn_floor(&self, x: f32, z: f32, clearance: f32) -> Option<f32> {
        let hits = self.vertical_hits_with_flags(x, z);
        let mut best: Option<(f32, bool)> = None;
        for (i, &(y, up, rules)) in hits.iter().enumerate() {
            if !up || rules & flags::NO_WALK != 0 {
                continue;
            }
            let above = hits[i + 1..].iter().find(|a| a.0 > y + 0.01);
            if above.is_some_and(|a| a.0 - y < clearance) {
                continue;
            }
            let indoor = above.is_some_and(|a| !a.1);
            // Le plus haut intérieur l'emporte ; à défaut le plus haut sol.
            best = match best {
                Some((_, true)) if !indoor => best,
                _ => Some((y, indoor)),
            };
        }
        best.map(|(y, _)| y)
    }

    /// Empreinte du fichier (FNV-1a 64 bits de [`CollisionMesh::to_bytes`]) :
    /// client et serveur vérifient ainsi qu'ils simulent dans la même
    /// géométrie. Jamais 0 (réservé à « sol plat »).
    pub fn checksum(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in self.to_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash.max(1)
    }
}

/// Point du triangle `abc` le plus proche de `p` (Ericson, « Real-Time
/// Collision Detection », 5.1.5).
pub fn closest_point_on_triangle(p: [f32; 3], a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return add(a, scale(ab, v));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return add(a, scale(ac, w));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return add(b, scale(sub(c, b), w));
    }
    let denom = 1.0 / (va + vb + vc);
    let (v, w) = (vb * denom, vc * denom);
    add(a, add(scale(ab, v), scale(ac, w)))
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub(crate) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn length(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}
fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = length(a);
    if len > 0.0 { scale(a, 1.0 / len) } else { a }
}

/// Möller–Trumbore, sans élimination des faces arrière.
fn ray_triangle(
    origin: [f32; 3],
    dir: [f32; 3],
    a: [f32; 3],
    b: [f32; 3],
    c: [f32; 3],
) -> Option<f32> {
    let (e1, e2) = (sub(b, a), sub(c, a));
    let p = cross(dir, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub(origin, a);
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(dir, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = dot(e2, q) * inv;
    (t >= 0.0).then_some(t)
}

/// Intersection de la verticale `(x, z)` avec le triangle, s'il la coupe.
fn vertical_hit(a: [f32; 3], b: [f32; 3], c: [f32; 3], x: f32, z: f32) -> Option<f32> {
    let d = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
    if d.abs() < 1e-12 {
        return None;
    }
    let weight =
        |p: [f32; 3], q: [f32; 3]| ((p[2] - q[2]) * (x - c[0]) + (q[0] - p[0]) * (z - c[2])) / d;
    let (l1, l2) = (weight(b, c), weight(c, a));
    let l3 = 1.0 - l1 - l2;
    (l1 >= 0.0 && l2 >= 0.0 && l3 >= 0.0).then(|| l1 * a[1] + l2 * b[1] + l3 * c[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un sol de 10 × 10 m à y = 0 (face vers le haut) et un plafond à 3 m.
    fn room() -> CollisionMesh {
        let vertices = vec![
            [-5.0, 0.0, -5.0],
            [5.0, 0.0, -5.0],
            [5.0, 0.0, 5.0],
            [-5.0, 0.0, 5.0],
            [-5.0, 3.0, -5.0],
            [5.0, 3.0, -5.0],
            [5.0, 3.0, 5.0],
            [-5.0, 3.0, 5.0],
        ];
        // Sol : sens trigonométrique vu d'en haut ; plafond : inverse.
        let triangles = vec![[0, 3, 2], [0, 2, 1], [4, 5, 6], [4, 6, 7]];
        CollisionMesh::new(vertices, triangles)
    }

    #[test]
    fn rays_hit_the_nearest_triangle() {
        let mesh = room();
        let down = mesh
            .raycast([1.0, 1.5, 1.0], [0.0, -1.0, 0.0], 100.0)
            .unwrap();
        assert!((down.distance - 1.5).abs() < 1e-6);
        assert_eq!(down.normal, [0.0, 1.0, 0.0]);
        let up = mesh
            .raycast([1.0, 1.5, 1.0], [0.0, 2.0, 0.0], 100.0)
            .unwrap();
        assert!((up.distance - 1.5).abs() < 1e-6);
        assert_eq!(up.normal, [0.0, -1.0, 0.0]);
        assert_eq!(mesh.raycast([1.0, 1.5, 1.0], [0.0, -1.0, 0.0], 1.0), None);
        assert_eq!(mesh.raycast([9.0, 1.5, 1.0], [0.0, -1.0, 0.0], 100.0), None);
    }

    #[test]
    fn vertical_hits_report_floors_and_ceilings() {
        let hits = room().vertical_hits(0.5, -0.5);
        assert_eq!(hits, vec![(0.0, true), (3.0, false)]);
    }

    #[test]
    fn round_trips_through_bytes_and_rejects_bad_files() {
        let mesh = room();
        let bytes = mesh.to_bytes();
        let back = CollisionMesh::from_bytes(&bytes).unwrap();
        assert_eq!(back.vertices(), mesh.vertices());
        assert_eq!(back.triangles(), mesh.triangles());
        assert_eq!(
            CollisionMesh::from_bytes(b"PNG.....").unwrap_err(),
            CollisionError::NotCollision
        );
        assert_eq!(
            CollisionMesh::from_bytes(&bytes[..bytes.len() - 1]).unwrap_err(),
            CollisionError::Truncated
        );
        let mut bad = bytes.clone();
        let last = bad.len() - mesh.triangles().len() - 4;
        bad[last..last + 4].copy_from_slice(&99u32.to_le_bytes());
        assert_eq!(
            CollisionMesh::from_bytes(&bad).unwrap_err(),
            CollisionError::BadIndex(99)
        );
    }

    #[test]
    fn hierarchy_matches_brute_force_on_a_large_grid() {
        // Grille de 60 × 60 cases légèrement bosselée : 7 200 triangles.
        let n = 60;
        let mut vertices = Vec::new();
        for z in 0..=n {
            for x in 0..=n {
                let h = ((x * 7 + z * 13) % 5) as f32 * 0.1;
                vertices.push([x as f32, h, z as f32]);
            }
        }
        let mut triangles = Vec::new();
        for z in 0..n {
            for x in 0..n {
                let i = (z * (n + 1) + x) as u32;
                let row = (n + 1) as u32;
                triangles.push([i, i + row, i + row + 1]);
                triangles.push([i, i + row + 1, i + 1]);
            }
        }
        let mesh = CollisionMesh::new(vertices, triangles);
        assert!(
            mesh.depth() > 5 && mesh.depth() < 20,
            "profondeur {}",
            mesh.depth()
        );
        for k in 0..200 {
            let origin = [
                (k * 37 % 600) as f32 / 10.0,
                5.0,
                (k * 53 % 600) as f32 / 10.0,
            ];
            let dir = [
                ((k % 7) as f32 - 3.0) * 0.1,
                -1.0,
                ((k % 5) as f32 - 2.0) * 0.1,
            ];
            let fast = mesh.raycast(origin, dir, 100.0);
            for max in [1.0, 5.0, 100.0] {
                let near = mesh.raycast(origin, dir, max).is_some();
                assert_eq!(mesh.blocked(origin, dir, max), near);
            }
            // Force brute.
            let d = normalize(dir);
            let slow = (0..mesh.triangles().len() as u32)
                .filter_map(|t| {
                    let [a, b, c] = mesh.corners(t);
                    ray_triangle(origin, d, a, b, c).map(|dist| (dist, t))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            assert_eq!(fast.map(|h| h.distance), slow.map(|s| s.0), "rayon {k}");
        }
    }

    #[test]
    fn flags_round_trip_and_forbid_walking() {
        let room = room();
        let mesh = CollisionMesh::with_flags(
            room.vertices().to_vec(),
            room.triangles().to_vec(),
            vec![flags::NO_WALK | flags::PLAYER_ONLY, 0, 0x80, 0],
        );
        assert_eq!(mesh.flags(), &[3, 0, 0, 0], "bits inconnus ignorés");
        let back = CollisionMesh::from_bytes(&mesh.to_bytes()).unwrap();
        assert_eq!(back.flags(), mesh.flags());
        // Triangle 0 (règle NO_WALK) et triangle 1 (sans) du même sol plat.
        let on = |x: f32, z: f32| mesh.raycast([x, 1.0, z], [0.0, -1.0, 0.0], 5.0).unwrap();
        let (a, b) = (on(-2.0, 2.0), on(2.0, -2.0));
        assert_eq!((a.triangle, b.triangle), (0, 1));
        assert!(!mesh.walkable(&a, 0.7));
        assert!(mesh.walkable(&b, 0.7));
        // Version 1 (sans règles) toujours lue.
        let mut v1 = room.to_bytes();
        v1.truncate(v1.len() - room.triangles().len());
        v1[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(CollisionMesh::from_bytes(&v1).unwrap().flags(), &[0; 4]);
    }

    #[test]
    fn spawn_prefers_indoor_walkable_floors() {
        // Pièce (sol 0, plafond 3), et un toit à 3 sous lequel… le plafond :
        // l'intérieur (0) l'emporte sur le dessus du plafond s'il était un sol.
        let room = room();
        assert_eq!(room.spawn_floor(1.0, 1.0, 2.2), Some(0.0));
        assert_eq!(room.spawn_floor(1.0, 1.0, 3.5), None, "trop bas de plafond");
        // Sol « No Walk » : pas un point d'apparition.
        let slippery = CollisionMesh::with_flags(
            room.vertices().to_vec(),
            room.triangles().to_vec(),
            vec![flags::NO_WALK; 4],
        );
        assert_eq!(slippery.spawn_floor(1.0, 1.0, 2.2), None);
        assert_ne!(room.checksum(), slippery.checksum());
        assert_eq!(
            room.checksum(),
            CollisionMesh::from_bytes(&room.to_bytes())
                .unwrap()
                .checksum()
        );
    }

    #[test]
    fn degenerate_triangles_are_dropped() {
        let mesh = CollisionMesh::new(
            vec![[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            vec![[0, 1, 2], [0, 3, 1], [0, 1, 7]],
        );
        assert_eq!(mesh.triangles(), &[[0, 3, 1]]);
    }
}
