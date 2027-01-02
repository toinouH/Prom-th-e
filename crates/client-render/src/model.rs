// SPDX-License-Identifier: MIT
//! Passe d'affichage d'un modèle (héros ou map) avec le shader `model.slang`.
//!
//! Le jeu décrit la scène ([`ModelScene`] : des instances, chacune un
//! maillage, une matrice et éventuellement les matériaux de ses parties) et
//! le point de vue ([`ModelCamera`]). La passe téléverse chaque maillage une
//! fois (gardé tant qu'une instance l'utilise), range les textures de
//! couleur dans des tableaux (voir [`textures`]), regroupe les
//! instances par (tableau, maillage, partie), calcule la projection selon la
//! taille de chaque vue et dessine avec un tampon de profondeur à elle. Comme le triangle, elle s'insère dans
//! `Core2d` après la passe principale, sans aucun pipeline de matériaux Bevy.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use bevy::core_pipeline::{Core2d, Core2dSystems};
use bevy::math::{Mat4, Vec3};
use bevy::mesh::VertexBufferLayout;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::{
    AddressMode, BindGroup, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, BlendState, Buffer, BufferBinding,
    BufferBindingType, BufferDescriptor, BufferInitDescriptor, BufferUsages,
    CachedRenderPipelineId, ColorTargetState, ColorWrites, CompareFunction, DepthBiasState,
    DepthStencilState, Extent3d, Face, FilterMode, FragmentState, IndexFormat, LoadOp,
    MultisampleState, Operations, Origin3d, PipelineCache, PrimitiveState,
    RenderPassDepthStencilAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler,
    SamplerBindingType, SamplerDescriptor, ShaderStages, SpecializedRenderPipeline,
    SpecializedRenderPipelines, StoreOp, TexelCopyBufferLayout, TexelCopyTextureInfo,
    TextureAspect, TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType,
    TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension, VertexAttribute,
    VertexFormat, VertexState, VertexStepMode,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{Msaa, ViewTarget};
use bevy::render::{GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use client_assets::model::{ModelMesh, Vertex};
use client_assets::texture::TextureData;
use client_shaders::{MODEL, SHADOW, Stage, model, shadow};
use glam::camera::rh::{proj::directx::perspective, view::look_at_mat4};

use crate::lamps::{self, LampMaps, LampShadows};
use crate::lighting::{self, Lighting, MapLight, Reflections};
use crate::resolution::{self, Reduced, Resolution};
use crate::sky::{SkyGrid, SkyProbes};
use crate::textures::{self, TextureArrays};

const _: () = assert!(model::frame::GROUP == 0);
const _: () = assert!(model::base_colors::GROUP == 1 && model::base_color_sampler::GROUP == 1);
// Les tableaux d'occlusion ont la même forme que ceux de couleur (même
// disposition de groupe, liaisons 0 et 1).
const _: () = assert!(
    model::occlusions::GROUP == 2
        && model::occlusions::BINDING == model::base_colors::BINDING
        && model::occlusion_sampler::BINDING == model::base_color_sampler::BINDING
);
// Relief et surface : un groupe, un échantillonneur.
const _: () = assert!(
    model::reliefs::GROUP == 3 && model::relief_sampler::GROUP == 3 && model::surfaces::GROUP == 3
);
const _: () = assert!(
    model::projections::GROUP == 0
        && model::poses::GROUP == 0
        && shadow::poses::GROUP == 0
        && model::projection_sampler::GROUP == 0
        && model::shadow_map::GROUP == 0
        && model::shadow_sampler::GROUP == 0
        && model::light_data::GROUP == 0
        && shadow::sun::GROUP == 0
);

/// Format du tampon de profondeur de la passe.
const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;
/// Images dessinées avec une nouvelle profondeur avant de refaire la carte d'ombre
/// (voir [`ModelPipeline::shadow_late`]).
const SHADOW_DELAY: u8 = 3;
/// Zones d'ombre du soleil, une couche de la carte d'ombre chacune.
const ZONES: usize = lighting::SHADOW_EXTENTS.len();
const _: () = assert!(ZONES == 4);
/// Pas entre les paramètres de deux zones dans leur tampon (alignement
/// demandé par wgpu pour un décalage de tampon uniforme).
const SHADOW_STRIDE: u64 = 256;
const _: () = assert!(shadow::ShadowParams::SIZE as u64 <= SHADOW_STRIDE);
/// Format de la carte d'ombre.
const SHADOW_FORMAT: TextureFormat = TextureFormat::Depth32Float;

/// Matériau d'une partie de maillage.
#[derive(Clone, Debug, PartialEq)]
pub struct PartMaterial {
    /// Couleur multipliée à celle des sommets et de la texture (linéaire).
    pub color: [f32; 3],
    /// Texture de couleur ; partagée entre les instances.
    pub base_color: Option<Arc<TextureData>>,
    /// Partie non dessinée (matériau pas encore pris en charge).
    pub hidden: bool,
    /// Découpée selon l'alpha de sa texture (décalques) : les pixels sous
    /// 50 % ne sont pas dessinés, le reste est opaque. Dessinée comme une
    /// couche superposée (voir `overlay`).
    pub cutout: bool,
    /// Seconde couche de couleur, mêlée à `base_color` au pixel selon
    /// l'alpha des couleurs de sommet (1 : `base_color`, 0 : celle-ci).
    /// Doit avoir le même format, la même taille et les mêmes mipmaps que
    /// `base_color` (voir `TextureData::layer_pair`).
    pub second_color: Option<Arc<TextureData>>,
    /// Couche posée sur une autre surface (terrain, marquages) : dessinée
    /// après les surfaces opaques, mélangée selon l'alpha des sommets,
    /// légèrement avancée et sans écrire la profondeur. Évite que les deux
    /// surfaces confondues se disputent les pixels.
    pub overlay: bool,
    /// Opacité d'une surface translucide (vitre) : dessinée comme une
    /// couche superposée, mélangée avec cette opacité. `None` : opaque.
    pub translucent: Option<f32>,
    /// Mélange additif (hologrammes, cônes de lumière) : la couleur, non
    /// éclairée, s'ajoute à ce qu'il y a derrière. Dessinée avec les
    /// couches superposées, sans tri.
    pub additive: bool,
    /// Occlusion ambiante (canal rouge) ; assombrit l'ambiance. Ignorée sans `base_color`.
    pub occlusion: Option<Arc<TextureData>>,
    /// L'occlusion lit le second jeu de coordonnées (`Vertex::uv1`).
    pub occlusion_uv1: bool,
    /// Relief : normales (X, Y vers le haut de la texture ; Z reconstruit).
    /// Demande des tangentes (`Vertex::tangent`). Ignoré sans `base_color`.
    pub normals: Option<Arc<TextureData>>,
    /// Surface : rouge = réflectance puis métal, vert = brillance (voir
    /// `model.slang`). `None` : mate. Ignorée sans `base_color`.
    pub surface: Option<Arc<TextureData>>,
}

/// Pose d'un personnage : déplacement de chaque segment (`client_assets::rig`)
/// ou os (`client_assets::skeleton`) depuis la pose de référence, dans le
/// repère du modèle.
pub type Pose = [Mat4];

/// Texels par matrice : trois lignes de quatre flottants.
const POSE_TEXELS: usize = 3;

/// Où une instance se voit.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Shown {
    #[default]
    Everywhere,
    /// À l'écran, sans ombre : les balles et les impacts.
    View,
    /// De même, agrandi d'autant autour du centre de l'écran : les mains et
    /// l'arme du joueur, que le jeu voit avec un champ plus étroit que le décor.
    Held(f32),
    /// Son ombre seulement : le corps du joueur à la première personne.
    Shadow,
}

/// Un modèle placé dans la scène.
#[derive(Clone, Debug)]
pub struct ModelInstance {
    pub mesh: Arc<ModelMesh>,
    /// Repère du modèle → repère du monde (rotation et translation).
    pub transform: Mat4,
    /// Matériau de chaque partie du maillage. `None`, ou une partie sans
    /// entrée : couleur des sommets seule.
    pub materials: Option<Arc<[PartMaterial]>>,
    /// Pose, pour un maillage qui a un squelette (`ModelMesh::rig`).
    pub pose: Option<Arc<Pose>>,
    pub shown: Shown,
}

impl ModelInstance {
    /// Instance sans matériau propre (couleur des sommets).
    pub fn new(mesh: Arc<ModelMesh>, transform: Mat4) -> Self {
        Self {
            mesh,
            transform,
            materials: None,
            pose: None,
            shown: Shown::Everywhere,
        }
    }
}

/// Scène à afficher. Vide : la passe ne dessine rien (et le triangle de
/// démonstration reprend sa place).
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct ModelScene {
    /// Instances fixes (la carte) : rangées une fois par la passe tant que
    /// l'`Arc` ne change pas. Pour en changer une, remplacer l'`Arc`.
    pub fixed: Arc<Vec<ModelInstance>>,
    /// Instances mobiles (héros, entités) : rangées à chaque image.
    pub instances: Vec<ModelInstance>,
    /// Lumières de la carte ; leurs textures de projection sont rangées
    /// une fois tant que l'`Arc` ne change pas.
    pub lights: Arc<Vec<MapLight>>,
}

impl ModelScene {
    /// Un seul modèle, à l'origine.
    pub fn single(mesh: Arc<ModelMesh>) -> Self {
        Self {
            instances: vec![ModelInstance::new(mesh, Mat4::IDENTITY)],
            ..Self::default()
        }
    }
}

/// Point de vue sur le modèle, dans le repère du modèle (Y vers le haut).
#[derive(Resource, Clone, Copy, Debug, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct ModelCamera {
    pub eye: Vec3,
    pub target: Vec3,
    /// Champ de vision vertical, en radians.
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for ModelCamera {
    fn default() -> Self {
        Self {
            eye: Vec3::new(0.0, 1.0, 4.0),
            target: Vec3::new(0.0, 1.0, 0.0),
            fov_y: 40f32.to_radians(),
            near: 0.05,
            far: 500.0,
        }
    }
}

impl ModelCamera {
    /// Cadre une sphère (centre, rayon) vue depuis `direction` (normalisée).
    pub fn framing(center: Vec3, radius: f32, direction: Vec3) -> Self {
        let mut camera = Self::default();
        let radius = radius.max(0.01);
        let distance = radius / (camera.fov_y * 0.5).sin() * 1.15;
        camera.target = center;
        camera.eye = center + direction.normalize_or(Vec3::Z) * distance;
        camera.near = (distance - radius * 2.0).max(distance * 0.01);
        camera.far = distance + radius * 2.0;
        camera
    }

    /// Matrice vue-projection pour une vue de proportions `aspect`.
    /// Profondeur inversée : `near` → 1, `far` → 0. Avec un tampon en
    /// flottants 32 bits, la précision reste presque constante avec la
    /// distance (pas de scintillement des surfaces proches au loin).
    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        let view = look_at_mat4(self.eye, self.target, Vec3::Y);
        let projection = perspective(self.fov_y, aspect.max(1e-3), self.far, self.near);
        projection * view
    }
}

/// Mesures de la préparation du rendu dans le journal, chaque seconde
/// (`--fps`) : temps, fiches visibles sur le total, appels de dessin.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct RenderStatsLog(pub bool);

/// Vrai tant que le rendu attend un shader en compilation : l'image montre
/// encore l'ancien réglage, ou rien au démarrage. Lu par les captures.
#[derive(Resource, Clone, Debug, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub struct RenderPending(Arc<std::sync::atomic::AtomicBool>);

impl RenderPending {
    pub fn get(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn set(&self, pending: bool) {
        self.0.store(pending, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Opacité des surfaces translucides imposée en jeu (F4 / F5), à la place
/// de celle de leur matériau ; `None` : celle du matériau.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct TranslucentOpacity(pub Option<f32>);

/// Avancée des décalques et couches superposées vers l'œil, en mètres
/// (profondeur seule, leur place à l'écran ne change pas) : assez pour
/// qu'ils ne s'enfoncent pas dans un sol inégal, pas trop pour ne pas
/// passer devant un objet posé dessus. Choisie à l'œil, réglable en jeu.
#[derive(Resource, Clone, Copy, Debug, PartialEq, ExtractResource)]
#[extract_app(RenderApp)]
pub struct DecalLift(pub f32);

impl Default for DecalLift {
    fn default() -> Self {
        Self(0.05)
    }
}

#[derive(Resource, Clone)]
struct ModelShader {
    model: Handle<Shader>,
    shadow: Handle<Shader>,
    upscale: Handle<Shader>,
}

pub(crate) fn build(
    app: &mut App,
    shader: Handle<Shader>,
    shadow: Handle<Shader>,
    upscale: Handle<Shader>,
) {
    app.init_resource::<ModelScene>()
        .init_resource::<ModelCamera>()
        .init_resource::<RenderStatsLog>()
        .init_resource::<RenderPending>()
        .init_resource::<DecalLift>()
        .init_resource::<TranslucentOpacity>()
        .init_resource::<Lighting>()
        .init_resource::<Resolution>()
        .init_resource::<SkyProbes>()
        .init_resource::<LampShadows>()
        .add_systems(PostUpdate, resolution::apply_antialiasing)
        .add_plugins((
            ExtractResourcePlugin::<Lighting>::default(),
            ExtractResourcePlugin::<Resolution>::default(),
            ExtractResourcePlugin::<SkyProbes>::default(),
            ExtractResourcePlugin::<LampShadows>::default(),
            ExtractResourcePlugin::<ModelScene>::default(),
            ExtractResourcePlugin::<ModelCamera>::default(),
            ExtractResourcePlugin::<DecalLift>::default(),
            ExtractResourcePlugin::<TranslucentOpacity>::default(),
            ExtractResourcePlugin::<RenderStatsLog>::default(),
            ExtractResourcePlugin::<RenderPending>::default(),
        ));

    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app
        .insert_resource(ModelShader {
            model: shader,
            shadow,
            upscale,
        })
        .allow_ambiguous_resource::<SpecializedRenderPipelines<ModelPipeline>>()
        .init_gpu_resource::<SpecializedRenderPipelines<ModelPipeline>>()
        .add_systems(RenderStartup, (init_model_pipeline, forget_model_views))
        .add_systems(
            Render,
            prepare_model
                .in_set(RenderSystems::Prepare)
                .ambiguous_with_all(),
        )
        .add_systems(
            Core2d,
            draw_model
                .after(Core2dSystems::MainPass)
                .before(Core2dSystems::EarlyPostProcess),
        );
}

/// Ressources GPU de la passe. Recréées à chaque `RenderStartup`, donc aussi
/// après une reprise du rendu sur un nouveau périphérique.
#[derive(Resource)]
struct ModelPipeline {
    layout: BindGroupLayoutDescriptor,
    textures_layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    uniform: Buffer,
    sampler: Sampler,
    bind_group: Option<BindGroup>,
    /// Maillages téléversés, par adresse de leur `Arc`.
    meshes: HashMap<usize, GpuMesh>,
    /// Textures de couleur (groupe 1) et d'occlusion (groupe 2).
    colors: TextureSet,
    occlusions: TextureSet,
    /// Textures de normales et de surface (groupe 3).
    reliefs: TextureSet,
    surfaces: TextureSet,
    detail_layout: BindGroupLayoutDescriptor,
    /// Groupe 3 de chaque paire (tableau de relief, tableau de surface).
    detail_groups: HashMap<(usize, usize), BindGroup>,
    /// Agrandissement, par format et échantillons de la cible.
    upscale_pipelines: HashMap<(TextureFormat, u32), CachedRenderPipelineId>,
    /// Textures de projection des lumières de la carte.
    projections: Option<Projections>,
    /// Lumières de la carte rangées par cases, pour le shader.
    light_grid: Option<GpuLightGrid>,
    /// Sondes de ciel (ou une seule, ignorée, tant qu'il n'y en a pas).
    sky: GpuSky,
    /// Cartes d'ombre des lampes (une vide tant qu'il n'y en a pas).
    lamps: GpuLamps,
    /// Celles reçues, gardées même si [`GpuLamps`] les a refusées.
    lamps_source: Option<Arc<LampMaps>>,
    /// Carte d'ombre du soleil (ou une carte vide d'un texel sans ombre).
    shadow: ShadowTarget,
    /// Images avant de recréer la carte d'ombre ; 0 : rien à faire. Sous OpenGL,
    /// les cartes NVIDIA n'ont qu'une petite mémoire pour écarter d'un coup les
    /// pixels cachés, donnée aux profondeurs dans l'ordre de leur création : une
    /// ombre de 1536 à 2304 de côté, créée avant l'image (fenêtre agrandie), la
    /// prenait toute, et l'image coûtait trois fois plus.
    shadow_late: u8,
    /// Ombre de la carte gardée à part de celle des mobiles : demande de
    /// copier une texture de profondeur, ce que wgpu ne sait pas faire sous GL
    /// (il la lit comme une couleur).
    split_shadows: bool,
    shadow_sampler: Sampler,
    shadow_layout: BindGroupLayoutDescriptor,
    shadow_shader: Handle<Shader>,
    shadow_uniform: Buffer,
    /// Poses des personnages animés, et ce qui y est écrit.
    poses: (bevy::render::render_resource::Texture, TextureView),
    pose_bytes: Vec<u8>,
    /// Un groupe par zone (vide : pas encore créés).
    shadow_bind_groups: Vec<BindGroup>,
    /// Vue-projection du soleil pour chaque zone à cette image (ombre active).
    shadow_matrices: Option<[Mat4; ZONES]>,
    /// Contenu de chaque zone, gardé d'une image à l'autre.
    shadow_zones: [ShadowZone; ZONES],
    /// Pipeline de la carte d'ombre (profondeur seule), créé au premier
    /// besoin.
    shadow_pipeline: Option<CachedRenderPipelineId>,
    /// Groupe 0 à refaire (textures de projection ou carte d'ombre changées).
    frame_stale: bool,
    instances: Option<Buffer>,
    /// Lots de la frame, triés par tableau de textures.
    batches: Vec<Batch>,
    /// Lots de la carte, rangés une fois.
    fixed: Option<FixedCache>,
    /// Change à chaque rangement de la carte.
    fixed_generation: u32,
    /// Maillages des instances mobiles à la dernière image.
    mobile_meshes: Vec<usize>,
    /// Numéro des tableaux de textures (change à chaque reconstruction).
    texture_generation: usize,
    /// Fiches écrites à la dernière image (réécrites seulement si elles changent).
    bytes: Vec<u8>,
    /// Proportions de la dernière vue.
    aspect: f32,
    stats: PrepareStats,
    stats_started: Option<std::time::Instant>,
}

/// Textures de projection des lumières, dans un seul tableau.
struct Projections {
    /// Adresse du vecteur de lumières rangé.
    lights: usize,
    _texture: bevy::render::render_resource::Texture,
    view: TextureView,
    /// Couche de chaque lumière (`None` : sans texture utilisable).
    layers: Vec<Option<u32>>,
}

/// Adresse du vecteur de lumières, échelle (bits), niveau et adresse des
/// cartes d'ombre des lampes (0 : aucune).
type GridKey = (usize, u32, lighting::LightingLevel, usize);

/// Grille des lumières dans sa texture, et ce qui l'a produite.
struct GpuLightGrid {
    key: GridKey,
    grid: lighting::LightGrid,
    view: TextureView,
}

/// Sondes de ciel dans leur texture 3D.
struct GpuSky {
    /// Grille rangée, gardée pour la reconnaître à l'image suivante.
    grid: Option<Arc<SkyGrid>>,
    view: TextureView,
}

impl GpuSky {
    fn new(device: &RenderDevice, queue: &RenderQueue, grid: Option<Arc<SkyGrid>>) -> Self {
        let size = grid.as_ref().map_or(UVec3::ONE, |g| g.size);
        let size = Extent3d {
            width: size.x,
            height: size.y,
            depth_or_array_layers: size.z,
        };
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("model_sky"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        if let Some(grid) = &grid {
            queue.write_texture(
                texture.as_image_copy(),
                grid.texels.as_flattened(),
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: Some(size.height),
                },
                size,
            );
        }
        Self {
            grid,
            view: texture.create_view(&TextureViewDescriptor::default()),
        }
    }
}

/// Cartes d'ombre des lampes dans leur texture.
struct GpuLamps {
    maps: Option<Arc<LampMaps>>,
    view: TextureView,
}

impl GpuLamps {
    fn new(device: &RenderDevice, queue: &RenderQueue, maps: Option<Arc<LampMaps>>) -> Self {
        // Trop de lampes pour une texture : pas d'ombre plutôt qu'une erreur.
        let limit = device.limits().max_texture_dimension_2d as usize / lamps::TILE;
        let maps = maps.filter(|maps| maps.len().div_ceil(lamps::COLUMNS) <= limit);
        let (bytes, width, rows) = match &maps {
            Some(maps) => {
                let (bytes, rows) = maps.atlas();
                (bytes, lamps::COLUMNS * lamps::TILE, rows)
            }
            None => (vec![0; lamps::TEXEL * lamps::TILE], 1, 1),
        };
        let size = Extent3d {
            width: width as u32,
            height: (rows * lamps::TILE) as u32,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("model_lamp_shadows"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            &bytes,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * lamps::TEXEL as u32),
                rows_per_image: Some(size.height),
            },
            size,
        );
        Self {
            maps,
            view: texture.create_view(&TextureViewDescriptor::default()),
        }
    }
}

/// Vrai si les deux options citent le même objet, ou sont vides.
fn same_arc<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// Carte d'ombre : une couche par zone. Côté en texels (0 : pas d'ombre),
/// vue de toutes les couches pour la lecture, et une vue par couche pour le
/// dessin.
struct ShadowTarget {
    resolution: u32,
    texture: bevy::render::render_resource::Texture,
    view: TextureView,
    layers: Vec<TextureView>,
    /// Ombre de la carte seule, pour les zones avec des mobiles : recopiée
    /// dans la carte d'ombre avant d'y dessiner les mobiles. `None` : pas
    /// d'ombre, ou copie impossible (la carte est alors redessinée avec eux).
    scenery: Option<Scenery>,
}

struct Scenery {
    texture: bevy::render::render_resource::Texture,
    layers: Vec<TextureView>,
}

/// Instances qui projettent une ombre dans une zone, et leurs lots
/// (maillage, partie, instances).
#[derive(Default)]
struct Casters {
    /// Tampon à elles (carte) ; sinon elles sont rangées dans celui des
    /// instances, à partir de `base` (mobiles).
    buffer: Option<Buffer>,
    base: u64,
    batches: Vec<(usize, usize, std::ops::Range<u32>)>,
    bytes: Vec<u8>,
    /// Empreinte des poses : leur changement redessine l'ombre, sans renvoyer
    /// les instances.
    poses: Vec<u32>,
}

impl Casters {
    /// Range les surfaces opaques qui touchent la zone. Rend vrai si le
    /// contenu a changé.
    fn fill(&mut self, groups: &Groups, matrix: &Mat4, extent: f32, tile: u32) -> bool {
        // Plus petit qu'un texel de la zone : ombre invisible.
        let smallest = extent / tile as f32;
        let mut by_part: BTreeMap<(usize, usize), Vec<&Entry>> = BTreeMap::new();
        for (&(pass, _, _, _, mesh, part), entries) in &groups.batches {
            if pass != 0 {
                continue;
            }
            let casters = entries.iter().filter(|e| {
                !matches!(e.shown, Shown::View | Shown::Held(_))
                    && e.radius >= smallest
                    && lighting::in_shadow_box(matrix, extent, e.center, e.radius)
            });
            by_part.entry((mesh, part)).or_default().extend(casters);
        }
        let (mut batches, mut bytes, mut poses) = (Vec::new(), Vec::new(), Vec::new());
        let mut next = 0u32;
        for ((mesh, part), entries) in by_part {
            let start = next;
            for entry in entries {
                for value in &entry.record[..16] {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                // Le reste de la fiche ne sert pas à l'ombre.
                bytes.resize(bytes.len() + (INSTANCE_FLOATS - 16) * 4, 0);
                if entry.pose != 0 {
                    poses.push(entry.pose);
                }
                next += 1;
            }
            if next > start {
                batches.push((mesh, part, start..next));
            }
        }
        if batches == self.batches && bytes == self.bytes && poses == self.poses {
            return false;
        }
        self.poses = poses;
        self.batches = batches;
        self.bytes = bytes;
        true
    }

    /// Envoie les instances dans un tampon à elles.
    fn upload(&mut self, device: &RenderDevice, queue: &RenderQueue) {
        if !self.bytes.is_empty() {
            let needed = self.bytes.len() as u64;
            if self.buffer.as_ref().is_none_or(|b| b.size() < needed) {
                self.buffer = Some(device.create_buffer(&BufferDescriptor {
                    label: Some("model_shadow_casters"),
                    size: needed.next_power_of_two().max(INSTANCE_SIZE * 16),
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            if let Some(buffer) = &self.buffer {
                queue.write_buffer(buffer, 0, &self.bytes);
            }
        }
    }

    fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        meshes: &HashMap<usize, GpuMesh>,
        shared: Option<&Buffer>,
    ) {
        let Some(buffer) = self.buffer.as_ref().or(shared) else {
            return;
        };
        let mut bound_mesh = None;
        for (mesh, part, range) in &self.batches {
            let Some(gpu) = meshes.get(mesh) else {
                continue;
            };
            let Some(indices) = gpu.parts.get(*part).filter(|r| !r.is_empty()) else {
                continue;
            };
            if bound_mesh != Some(*mesh) {
                pass.set_vertex_buffer(0, (*gpu.vertices).slice(..));
                pass.set_index_buffer((*gpu.indices).slice(..), IndexFormat::Uint32);
                bound_mesh = Some(*mesh);
            }
            let start = self.base + u64::from(range.start) * INSTANCE_SIZE;
            let end = self.base + u64::from(range.end) * INSTANCE_SIZE;
            pass.set_vertex_buffer(1, (**buffer).slice(start..end));
            pass.draw_indexed(indices.clone(), 0, 0..range.len() as u32);
        }
    }
}

/// Une zone d'ombre : la carte est triée et dessinée quand la zone avance,
/// les mobiles quand ils bougent. Rien n'est refait si rien n'a changé.
#[derive(Default)]
struct ShadowZone {
    /// Vue du soleil et rangement de la carte dont vient `fixed`.
    key: Option<(Mat4, u32)>,
    fixed: Casters,
    mobile: Casters,
    /// Carte à redessiner, mobiles à redessiner ; remis à faux par le dessin.
    fixed_stale: std::sync::atomic::AtomicBool,
    mobile_stale: std::sync::atomic::AtomicBool,
}

/// Textures d'un usage (couleur, occlusion, relief, surface), rangées en
/// tableaux ; vides quand le réglage qui s'en sert est coupé.
#[derive(Default)]
struct TextureSet {
    arrays: Option<TextureArrays>,
    /// Textures des instances mobiles au dernier rangement, triées.
    mobile: Vec<usize>,
    on: bool,
}

/// Texture d'un usage dans un matériau.
type Pick = fn(&PartMaterial) -> Option<&Arc<TextureData>>;

/// Textures choisies par `picks` dans `instances`.
fn picked<'a>(
    instances: &'a [ModelInstance],
    picks: &'a [Pick],
) -> impl Iterator<Item = &'a Arc<TextureData>> {
    instances
        .iter()
        .flat_map(|instance| &instance.materials)
        .flat_map(|materials| &**materials)
        .flat_map(move |material| picks.iter().filter_map(move |pick| pick(material)))
}

impl TextureSet {
    /// Range de nouveau les textures si la carte ou le réglage a changé. Vrai
    /// alors. Celles qu'apportent les instances mobiles sont ajoutées à la
    /// suite et gardées : un éclair de tir va et vient sans que rien soit
    /// refait.
    ///
    /// La carte n'est parcourue que dans ce cas : à chaque image, seules les
    /// textures des instances mobiles (quelques-unes) sont comparées.
    fn update(
        &mut self,
        (device, queue): (&RenderDevice, &RenderQueue),
        (layout, sampler): (&BindGroupLayout, &Sampler),
        scene: &ModelScene,
        fixed_changed: bool,
        on: bool,
        (name, picks): (&str, &[Pick]),
    ) -> bool {
        let mut mobile: Vec<usize> = if on {
            picked(&scene.instances, picks).map(textures::key).collect()
        } else {
            Vec::new()
        };
        mobile.sort_unstable();
        mobile.dedup();
        if self.arrays.is_some() && !fixed_changed && self.on == on && self.mobile == mobile {
            return false;
        }
        let replaced = fixed_changed || self.on != on;
        self.on = on;
        self.mobile = mobile;
        if let Some(arrays) = self.arrays.as_mut().filter(|_| !replaced) {
            let new = picked(&scene.instances, picks)
                .map(|texture| (textures::key(texture), texture))
                .filter(|(key, _)| on && !arrays.holds(*key));
            let new: BTreeMap<_, _> = new.collect();
            if !new.is_empty() {
                let new = new.into_values().cloned().collect();
                let more = TextureArrays::build(device, queue, layout, sampler, new);
                info!("{name}, en plus : {}", more.summary);
                arrays.extend(more);
            }
            return false;
        }
        let used: HashMap<usize, Arc<TextureData>> = if on {
            picked(&scene.fixed, picks)
                .chain(picked(&scene.instances, picks))
                .map(|texture| (textures::key(texture), texture.clone()))
                .collect()
        } else {
            HashMap::new()
        };
        let mut signature: Vec<usize> = used.keys().copied().collect();
        signature.sort_unstable();
        if self
            .arrays
            .as_ref()
            .is_some_and(|arrays| arrays.covers(&signature))
        {
            return false;
        }
        let used = used.into_values().collect();
        let arrays = TextureArrays::build(device, queue, layout, sampler, used);
        if !signature.is_empty() {
            info!("{name} : {}", arrays.summary);
        }
        self.arrays = Some(arrays);
        true
    }
}

/// Un appel de dessin : une partie d'un maillage, ses instances, et les
/// tableaux où elles lisent leurs textures de couleur et d'occlusion.
struct Batch {
    overlay: bool,
    array: usize,
    occlusion: usize,
    /// Tableaux de relief et de surface.
    detail: (usize, usize),
    mesh: usize,
    part: usize,
    instances: std::ops::Range<u32>,
    /// Fin des premières, celles qui cachent d'autres objets.
    hides: u32,
}

struct GpuMesh {
    /// Garde l'`Arc` vivant : son adresse sert de clé.
    _source: Arc<ModelMesh>,
    vertices: Buffer,
    indices: Buffer,
    /// Plage d'indices de chaque partie.
    parts: Vec<std::ops::Range<u32>>,
}

/// Taille d'une instance : une matrice 4×4 de `f32`, la couleur (rgb) et la
/// couche de texture (a), les options (découpe, opacité, seconde couche,
/// sortie), puis l'éclairage (couche d'occlusion, son jeu d'UV, couches de
/// relief et de surface).
const INSTANCE_SIZE: u64 = 112;
/// Flottants par instance.
const INSTANCE_FLOATS: usize = INSTANCE_SIZE as usize / 4;
/// Seuil de découpe des parties `cutout`.
/// Alpha sous lequel un pixel de décalque n'est pas dessiné (mélangé
/// au-dessus, par l'alpha de sa texture).
const CUTOFF: f32 = 1.0 / 255.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ModelKey {
    format: TextureFormat,
    samples: u32,
    /// Pipeline des couches superposées.
    overlay: bool,
    /// Profondeur seule des objets qui en cachent d'autres.
    depth: bool,
    reflections: Reflections,
}

/// Pipeline et profondeur propres à une vue.
#[derive(Component)]
struct ModelView {
    pipeline: CachedRenderPipelineId,
    overlay: CachedRenderPipelineId,
    /// Profondeur des objets qui cachent, avant les couleurs.
    depth_first: CachedRenderPipelineId,
    key: ModelKey,
    depth: TextureView,
    /// Taille et échantillons de la cible de Bevy, et réglages appliqués.
    full: (Extent3d, u32, Resolution, Reflections),
    /// Rendu plus petit que la cible, à agrandir.
    reduced: Option<Reduced>,
}

fn init_model_pipeline(
    mut commands: Commands,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    shader: Res<ModelShader>,
    adapter: Res<bevy::render::renderer::RenderAdapterInfo>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "model_frame",
        &[
            BindGroupLayoutEntry {
                binding: model::frame::BINDING,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::poses::BINDING,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::projections::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::projection_sampler::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::shadow_map::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Depth,
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::light_data::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::shadow_sampler::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Comparison),
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::sky_probes::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::lamp_shadows::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    );
    let shadow_layout = BindGroupLayoutDescriptor::new(
        "model_shadow",
        &[
            BindGroupLayoutEntry {
                binding: shadow::sun::BINDING,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: shadow::poses::BINDING,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    );
    let textures_layout = BindGroupLayoutDescriptor::new(
        "model_base_colors",
        &[
            BindGroupLayoutEntry {
                binding: model::base_colors::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: model::base_color_sampler::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
        ],
    );
    let detail_texture = |binding| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    };
    let detail_layout = BindGroupLayoutDescriptor::new(
        "model_details",
        &[
            detail_texture(model::reliefs::BINDING),
            BindGroupLayoutEntry {
                binding: model::relief_sampler::BINDING,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                count: None,
            },
            detail_texture(model::surfaces::BINDING),
        ],
    );
    let uniform = device.create_buffer(&BufferDescriptor {
        label: Some("model_frame"),
        size: model::FrameParams::SIZE as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let shadow_uniform = device.create_buffer(&BufferDescriptor {
        label: Some("model_shadow"),
        size: SHADOW_STRIDE * ZONES as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let poses = pose_texture(&device, [1, 1]);
    commands.insert_resource(ModelPipeline {
        poses,
        pose_bytes: Vec::new(),
        layout,
        textures_layout,
        shader: shader.model.clone(),
        uniform,
        sampler: textures::sampler(&device),
        bind_group: None,
        meshes: HashMap::new(),
        colors: TextureSet::default(),
        occlusions: TextureSet::default(),
        reliefs: TextureSet::default(),
        surfaces: TextureSet::default(),
        detail_layout,
        detail_groups: HashMap::new(),
        upscale_pipelines: HashMap::new(),
        projections: None,
        light_grid: None,
        sky: GpuSky::new(&device, &queue, None),
        lamps: GpuLamps::new(&device, &queue, None),
        lamps_source: None,
        shadow: shadow_target(&device, None, false),
        shadow_late: 0,
        split_shadows: adapter.backend != wgpu::Backend::Gl,
        shadow_sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("model_shadow"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            // Profondeur du soleil croissante en s'éloignant de lui : un
            // point est éclairé si rien n'est plus près du soleil.
            compare: Some(CompareFunction::LessEqual),
            ..Default::default()
        }),
        shadow_layout,
        shadow_shader: shader.shadow.clone(),
        shadow_uniform,
        shadow_bind_groups: Vec::new(),
        shadow_matrices: None,
        shadow_zones: Default::default(),
        shadow_pipeline: None,
        fixed_generation: 0,
        frame_stale: true,
        instances: None,
        fixed: None,
        mobile_meshes: Vec::new(),
        texture_generation: 0,
        bytes: Vec::new(),
        aspect: 16.0 / 9.0,
        stats: PrepareStats::default(),
        stats_started: None,
        batches: Vec::new(),
    });
}

/// Les identifiants de pipeline des vues ne valent que pour un périphérique.
fn forget_model_views(mut commands: Commands, views: Query<Entity, With<ModelView>>) {
    for entity in &views {
        commands.entity(entity).remove::<ModelView>();
    }
}

impl SpecializedRenderPipeline for ModelPipeline {
    type Key = ModelKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let vertex = MODEL
            .entry_point(Stage::Vertex)
            .expect("model.slang : point d'entrée vertex");
        let fragment = MODEL
            .named(key.reflections.entry_point())
            .expect("model.slang : point d'entrée fragment");
        let attribute = |location: u32, offset: u64, format| VertexAttribute {
            format,
            offset,
            shader_location: location,
        };
        RenderPipelineDescriptor {
            label: Some("model".into()),
            // Groupe 2 (occlusion) : même forme que le groupe 1 (couleur). La
            // profondeur seule n'a pas besoin des textures.
            layout: if key.depth {
                vec![self.layout.clone()]
            } else {
                vec![
                    self.layout.clone(),
                    self.textures_layout.clone(),
                    self.textures_layout.clone(),
                    self.detail_layout.clone(),
                ]
            },
            vertex: VertexState {
                shader: self.shader.clone(),
                entry_point: Some(vertex.name.into()),
                buffers: vec![
                    VertexBufferLayout {
                        array_stride: Vertex::SIZE as u64,
                        step_mode: VertexStepMode::Vertex,
                        attributes: vec![
                            attribute(0, 0, VertexFormat::Float32x3),
                            attribute(1, 12, VertexFormat::Float32x3),
                            attribute(2, 24, VertexFormat::Float32x3),
                            attribute(3, 36, VertexFormat::Float32x2),
                            attribute(9, 44, VertexFormat::Float32),
                            attribute(12, 48, VertexFormat::Float32x2),
                            attribute(13, 56, VertexFormat::Snorm8x4),
                        ],
                    },
                    VertexBufferLayout {
                        array_stride: INSTANCE_SIZE,
                        step_mode: VertexStepMode::Instance,
                        // Matrice (4 colonnes), matériau (rgb + couche),
                        // options, éclairage.
                        attributes: (0..7)
                            .map(|column| VertexAttribute {
                                format: VertexFormat::Float32x4,
                                offset: u64::from(column) * 16,
                                shader_location: match column {
                                    0..5 => 4 + column,
                                    5 => 10,
                                    _ => 11,
                                },
                            })
                            .collect(),
                    },
                ],
                ..default()
            },
            fragment: (!key.depth).then(|| FragmentState {
                shader: self.shader.clone(),
                entry_point: Some(fragment.name.into()),
                targets: vec![Some(ColorTargetState {
                    format: key.format,
                    // Alpha prémultiplié : mélange classique (rgb × a, a) et
                    // additif (rgb, 0) dans la même passe.
                    blend: key
                        .overlay
                        .then_some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            primitive: PrimitiveState {
                // glTF : faces avant dans le sens antihoraire.
                cull_mode: Some(Face::Back),
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(!key.overlay),
                // Profondeur inversée : plus grand = plus proche. Une couche
                // superposée passe à égalité et est un peu avancée.
                depth_compare: Some(if key.overlay {
                    CompareFunction::GreaterEqual
                } else {
                    CompareFunction::Greater
                }),
                stencil: default(),
                bias: if key.overlay {
                    DepthBiasState {
                        constant: 8,
                        slope_scale: 1.0,
                        clamp: 0.0,
                    }
                } else if key.depth {
                    // Un rien plus loin que la surface elle-même, qui passe
                    // donc devant malgré les arrondis des deux calculs.
                    DepthBiasState {
                        constant: -4,
                        slope_scale: -1.0,
                        clamp: 0.0,
                    }
                } else {
                    default()
                },
            }),
            multisample: MultisampleState {
                count: key.samples,
                ..default()
            },
            ..default()
        }
    }
}

/// Pipeline de la carte d'ombre : profondeur seule, mêmes tampons que la
/// passe des modèles.
fn shadow_pipeline_descriptor(pipeline: &ModelPipeline) -> RenderPipelineDescriptor {
    let vertex = SHADOW
        .entry_point(Stage::Vertex)
        .expect("shadow.slang : point d'entrée vertex");
    RenderPipelineDescriptor {
        label: Some("model_shadow".into()),
        layout: vec![pipeline.shadow_layout.clone()],
        vertex: VertexState {
            shader: pipeline.shadow_shader.clone(),
            entry_point: Some(vertex.name.into()),
            buffers: vec![
                VertexBufferLayout {
                    array_stride: Vertex::SIZE as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: vec![
                        VertexAttribute {
                            format: VertexFormat::Float32x3,
                            offset: 0,
                            shader_location: 0,
                        },
                        VertexAttribute {
                            format: VertexFormat::Float32x2,
                            offset: 48,
                            shader_location: 12,
                        },
                    ],
                },
                VertexBufferLayout {
                    array_stride: INSTANCE_SIZE,
                    step_mode: VertexStepMode::Instance,
                    attributes: (0..4)
                        .map(|column| VertexAttribute {
                            format: VertexFormat::Float32x4,
                            offset: u64::from(column) * 16,
                            shader_location: 4 + column,
                        })
                        .collect(),
                },
            ],
            ..default()
        },
        fragment: None,
        primitive: PrimitiveState {
            // Les deux faces : les surfaces d'une seule face (feuillages,
            // toiles) projettent aussi leur ombre.
            cull_mode: None,
            ..default()
        },
        depth_stencil: Some(DepthStencilState {
            format: SHADOW_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: default(),
            // Contre l'acné d'ombre, avec le décalage le long de la normale
            // du shader. Choisi à l'œil.
            bias: DepthBiasState {
                constant: 2,
                slope_scale: 2.0,
                clamp: 0.0,
            },
        }),
        multisample: MultisampleState::default(),
        ..default()
    }
}

/// Carte d'ombre de `resolution` texels de côté, ou d'un texel (aucune
/// ombre : le shader ne la lit pas).
fn shadow_target(device: &RenderDevice, resolution: Option<u32>, split: bool) -> ShadowTarget {
    let size = resolution.unwrap_or(1);
    let array = |label, layers: u32, usage| {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: SHADOW_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | usage,
            view_formats: &[],
        });
        let views: Vec<TextureView> = (0..layers)
            .map(|index| {
                texture.create_view(&TextureViewDescriptor {
                    dimension: Some(TextureViewDimension::D2),
                    base_array_layer: index,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        (texture, views)
    };
    // Toujours plusieurs couches : sous GL, une seule ferait une texture 2D,
    // pas un tableau.
    let (texture, layers) = array(
        "model_shadow",
        ZONES as u32,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    let scenery = resolution.filter(|_| split).map(|_| {
        let zones = lighting::MOBILE_SHADOW_ZONES as u32;
        let (texture, layers) = array("model_shadow_scenery", zones, TextureUsages::COPY_SRC);
        Scenery { texture, layers }
    });
    ShadowTarget {
        resolution: resolution.unwrap_or(0),
        view: texture.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        }),
        texture,
        layers,
        scenery,
    }
}

/// Range les textures de projection des lumières dans un seul tableau
/// (RGBA8 sRGB, une couche par texture, sans mipmaps : elles sont vues de
/// près dans le cône). Celles d'une autre taille que la première sont
/// écartées (signalées).
fn build_projections(
    device: &RenderDevice,
    queue: &RenderQueue,
    lights: &Arc<Vec<MapLight>>,
) -> Projections {
    let mut layers = Vec::with_capacity(lights.len());
    let mut images: Vec<Vec<u8>> = Vec::new();
    let mut known: HashMap<usize, u32> = HashMap::new();
    let mut size = None;
    let mut skipped = 0;
    for light in lights.iter() {
        let layer = light.projection.as_ref().and_then(|texture| {
            if let Some(layer) = known.get(&textures::key(texture)) {
                return Some(*layer);
            }
            let rgba = texture.decompressed();
            let extent = (rgba.width, rgba.height);
            if *size.get_or_insert(extent) != extent {
                skipped += 1;
                return None;
            }
            images.push(rgba.level(0).to_vec());
            let layer = images.len() as u32 - 1;
            known.insert(textures::key(texture), layer);
            Some(layer)
        });
        layers.push(layer);
    }
    let (width, height) = size.unwrap_or((1, 1));
    if images.is_empty() {
        images.push(vec![255; 4]);
    }
    let count = textures::array_layers(images.len());
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("model_projections"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: count,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (layer, pixels) in images.iter().enumerate() {
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: Origin3d {
                    x: 0,
                    y: 0,
                    z: layer as u32,
                },
                aspect: TextureAspect::All,
            },
            pixels,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    let projected = layers.iter().filter(|l| l.is_some()).count();
    if projected > 0 || skipped > 0 {
        info!(
            "lumières : {} avec texture de projection ({} texture(s)){}",
            projected,
            known.len(),
            if skipped > 0 {
                format!(", {skipped} écartée(s) (autre taille)")
            } else {
                String::new()
            }
        );
    }
    Projections {
        lights: Arc::as_ptr(lights) as usize,
        view: texture.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        }),
        _texture: texture,
        layers,
    }
}

/// Range les lumières par cases et envoie la grille dans une texture.
fn build_light_grid(
    device: &RenderDevice,
    queue: &RenderQueue,
    key: GridKey,
    lights: &[MapLight],
    layers: &[Option<u32>],
    shadows: Option<&LampMaps>,
    lighting: &Lighting,
) -> GpuLightGrid {
    let mut grid = lighting::LightGrid::build(lights, layers, shadows, lighting);
    let width = lighting::DATA_WIDTH;
    let height = grid.texels.len().div_ceil(width).max(1);
    grid.texels.resize(width * height, [0.0; 4]);
    let bytes: Vec<u8> = grid
        .texels
        .iter()
        .flatten()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let size = Extent3d {
        width: width as u32,
        height: height as u32,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("model_light_grid"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba32Float,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        &bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width as u32 * 16),
            rows_per_image: Some(height as u32),
        },
        size,
    );
    if grid.lights > 0 {
        info!(
            "lumières : {} affichée(s), grille {:?} de {:.1} m, {} au plus par case, {} Kio",
            grid.lights,
            grid.size,
            grid.cell,
            grid.busiest,
            bytes.len() / 1024
        );
    }
    // La copie du processeur ne sert plus.
    grid.texels = Vec::new();
    GpuLightGrid {
        key,
        grid,
        view: texture.create_view(&TextureViewDescriptor::default()),
    }
}

/// Fiche d'une instance pour une partie, et sa sphère englobante (pour le
/// tri par champ de vision et la distance des surfaces translucides).
#[derive(Clone, Copy)]
struct Entry {
    record: [f32; INSTANCE_FLOATS],
    center: Vec3,
    radius: f32,
    /// Empreinte de la pose (0 : aucune).
    pose: u32,
    shown: Shown,
}

/// Clé d'un lot : (passe, tableaux de couleur et d'occlusion, de relief et de
/// surface, maillage, partie). Passes : 0 opaque, 1 couches superposées, décalques
/// et additifs, 2 translucides.
type GroupKey = (u8, usize, usize, (usize, usize), usize, usize);

/// Instances rangées par lot.
#[derive(Default)]
struct Groups {
    /// Poses des personnages animés, prêtes à envoyer.
    poses: Vec<Arc<Pose>>,
    /// Poses, et texels par pose, au plus.
    pose_limit: usize,
    batches: BTreeMap<GroupKey, Vec<Entry>>,
    /// Une entrée par instance translucide : triées à chaque image.
    translucent: Vec<(GroupKey, Entry)>,
}

/// Lots de la carte (instances fixes), rangés une fois tant que la carte,
/// les tableaux de textures et l'opacité imposée ne changent pas.
struct FixedCache {
    scene: usize,
    textures: usize,
    opacity: Option<f32>,
    groups: Groups,
}

/// Mesures de la préparation, écrites dans le journal avec `--fps`.
#[derive(Default, Clone, Copy)]
struct PrepareStats {
    frames: u32,
    time: std::time::Duration,
    longest: std::time::Duration,
    instances: usize,
    visible: usize,
    batches: usize,
    uploads: u32,
    rebuilds: u32,
    /// Zones d'ombre à redessiner : carte, et mobiles.
    shadows: u32,
    mobile_shadows: u32,
}

fn mesh_key(mesh: &Arc<ModelMesh>) -> usize {
    Arc::as_ptr(mesh) as usize
}

/// Sphère englobante d'une instance, en coordonnées du monde.
fn bounding_sphere(instance: &ModelInstance) -> (Vec3, f32) {
    let [min, max] = instance.mesh.bounds.map(Vec3::from);
    let center = instance.transform.transform_point3((min + max) * 0.5);
    let scale = [
        instance.transform.x_axis,
        instance.transform.y_axis,
        instance.transform.z_axis,
    ]
    .iter()
    .map(|axis| axis.truncate().length())
    .fold(0.0, f32::max);
    (center, (max - min).length() * 0.5 * scale)
}

/// Cône de vision : plans des côtés de la vue (normales vers l'intérieur)
/// et plan proche, pour écarter ce que la caméra ne voit pas.
pub(crate) struct Frustum {
    planes: [Vec4; 5],
}

impl Frustum {
    /// Plans tirés de la matrice vue-projection (clip en z de 0 à w, comme
    /// DirectX ; profondeur inversée : le plan lointain est écarté, la
    /// distance est bornée ailleurs).
    pub(crate) fn new(view_projection: Mat4, eye: Vec3, forward: Vec3) -> Self {
        let row = |i: usize| view_projection.row(i);
        let normalize = |plane: Vec4| plane / plane.truncate().length().max(1e-6);
        let forward = forward.normalize_or(Vec3::NEG_Z);
        Self {
            planes: [
                normalize(row(3) + row(0)),
                normalize(row(3) - row(0)),
                normalize(row(3) + row(1)),
                normalize(row(3) - row(1)),
                // Derrière l'œil.
                forward.extend(-forward.dot(eye)),
            ],
        }
    }

    /// Faux seulement si la sphère est entièrement hors du cône.
    pub(crate) fn sees(&self, center: Vec3, radius: f32) -> bool {
        self.planes
            .iter()
            .all(|plane| plane.truncate().dot(center) + plane.w >= -radius)
    }
}

/// Range des instances par lot (voir [`Groups`]).
fn group(
    instances: &[ModelInstance],
    [arrays, occlusions, reliefs, surfaces]: [&TextureArrays; 4],
    opacity: Option<f32>,
    groups: &mut Groups,
) {
    for instance in instances {
        let mut record = [0f32; INSTANCE_FLOATS];
        record[..16].copy_from_slice(&instance.transform.to_cols_array());
        let (center, mut radius) = bounding_sphere(instance);
        let mut print = 0;
        if let Some(pose) = instance
            .pose
            .as_ref()
            .filter(|_| instance.mesh.posable())
            .filter(|pose| pose.len() * POSE_TEXELS <= groups.pose_limit)
            .filter(|_| groups.poses.len() < groups.pose_limit)
        {
            groups.poses.push(pose.clone());
            record[3] = groups.poses.len() as f32;
            print = pose
                .iter()
                .flat_map(|matrix| matrix.to_cols_array())
                .fold(1u32, |sum, v| {
                    sum.rotate_left(5) ^ v.to_bits().wrapping_mul(0x9E37_79B1)
                })
                .max(1);
            // Bras et jambes sortent de la boîte de la pose de référence.
            radius *= 1.4;
        }
        for part in 0..instance.mesh.parts.len() {
            let material = instance
                .materials
                .as_ref()
                .and_then(|materials| materials.get(part));
            if material.is_some_and(|m| m.hidden) {
                continue;
            }
            let color = material.map_or([1.0; 3], |m| m.color);
            let slot = material
                .and_then(|m| m.base_color.as_ref())
                .map_or(arrays.white, |texture| arrays.slot(texture));
            record[16..19].copy_from_slice(&color);
            record[19] = slot.layer as f32;
            // Occlusion : lue avec les coordonnées de la couleur, donc
            // seulement avec elle ; sinon la couche blanche.
            let occlusion = material
                .filter(|m| m.base_color.is_some())
                .and_then(|m| m.occlusion.as_ref())
                .map_or(occlusions.white, |texture| occlusions.slot(texture));
            record[24] = occlusion.layer as f32;
            record[25] = f32::from(material.is_some_and(|m| m.occlusion_uv1));
            // Relief et surface : couche + 1, ou 0 sans texture (rien n'est lu).
            let detail = |pick: Pick, arrays: &TextureArrays| {
                material
                    .filter(|m| m.base_color.is_some())
                    .and_then(pick)
                    .map(|texture| arrays.slot(texture))
                    .filter(|slot| *slot != arrays.white)
                    .map_or((0.0, arrays.white.array), |slot| {
                        (slot.layer as f32 + 1.0, slot.array)
                    })
            };
            let (relief_layer, relief_array) = detail(|m| m.normals.as_ref(), reliefs);
            let (surface_layer, surface_array) = detail(|m| m.surface.as_ref(), surfaces);
            record[26] = relief_layer;
            record[27] = surface_layer;
            record[20] = if material.is_some_and(|m| m.cutout) {
                CUTOFF
            } else {
                0.0
            };
            // Seconde couche : couche + 1 si elle est dans le même tableau
            // (sinon 0, la première couche seule).
            record[22] = material
                .and_then(|m| m.second_color.as_ref())
                .map(|texture| arrays.slot(texture))
                .filter(|second| second.array == slot.array && slot != arrays.white)
                .map_or(0.0, |second| second.layer as f32 + 1.0);
            // Décalques découpés : posés sur une autre surface, dessinés
            // comme les couches superposées (après, légèrement avancés, sans
            // écrire la profondeur) pour ne pas se disputer les pixels.
            // Opacité d'une vitre (0 : alpha des sommets, couches superposées),
            // éventuellement imposée en jeu.
            let translucent = material
                .and_then(|m| m.translucent)
                .map(|own| opacity.unwrap_or(own).clamp(0.01, 1.0));
            record[21] = translucent.unwrap_or(0.0);
            let additive = material.is_some_and(|m| m.additive);
            let pass = if translucent.is_some() && !additive {
                2
            } else if material.is_some_and(|m| m.overlay || m.cutout) || additive {
                1
            } else {
                0
            };
            // Mode de sortie : 0 opaque, 1 mélangé (alpha prémultiplié),
            // 2 additif.
            record[23] = match (pass, additive) {
                (_, true) => 2.0,
                (0, false) => 0.0,
                _ => 1.0,
            };
            // Dans la quatrième ligne de la matrice, toujours nulle ici.
            if let Shown::Held(zoom) = instance.shown {
                record[7] = zoom;
            }
            let entry = Entry {
                record,
                center,
                radius,
                pose: print,
                shown: instance.shown,
            };
            let key = (
                pass,
                slot.array,
                occlusion.array,
                (relief_array, surface_array),
                mesh_key(&instance.mesh),
                part,
            );
            if pass == 2 {
                groups.translucent.push((key, entry));
            } else {
                groups.batches.entry(key).or_default().push(entry);
            }
        }
    }
}

/// Un objet en cache d'autres si son rayon dépasse cette part de sa distance.
const HIDING: f32 = 0.25;
/// Pas, en mètres, du point d'où se compte cette distance.
const HIDING_STEP: f32 = 2.0;

/// Téléverse les maillages nouveaux, libère ceux qui ne servent plus, range
/// les instances par lot et écrit celles que la caméra peut voir.
///
/// Les instances fixes (la carte, [`ModelScene::fixed`]) ne sont rangées
/// qu'une fois tant que la carte ne change pas ; à chaque image, seules
/// leurs fiches visibles sont recopiées, avec les instances mobiles. Le
/// tampon n'est réécrit que si ce qui est visible a changé.
#[expect(clippy::too_many_arguments, reason = "état de la passe")]
fn upload_scene(
    device: &RenderDevice,
    queue: &RenderQueue,
    pipeline_cache: &PipelineCache,
    pipeline: &mut ModelPipeline,
    scene: &ModelScene,
    camera: &ModelCamera,
    aspect: f32,
    opacity: Option<f32>,
    lighting: &Lighting,
) {
    let started = std::time::Instant::now();
    let fixed_key = Arc::as_ptr(&scene.fixed) as *const () as usize;
    let all = || scene.fixed.iter().chain(&scene.instances);

    // Maillages : la carte n'est parcourue que quand elle change ; les
    // instances mobiles, à chaque image (quelques-unes).
    let fixed_changed = pipeline
        .fixed
        .as_ref()
        .is_none_or(|cache| cache.scene != fixed_key);
    let mut mobile_meshes: Vec<usize> = scene.instances.iter().map(|i| mesh_key(&i.mesh)).collect();
    mobile_meshes.sort_unstable();
    mobile_meshes.dedup();
    if fixed_changed || mobile_meshes != pipeline.mobile_meshes {
        let used: std::collections::HashSet<usize> = all().map(|i| mesh_key(&i.mesh)).collect();
        pipeline.meshes.retain(|address, _| used.contains(address));
        for instance in all() {
            let mesh = &instance.mesh;
            pipeline
                .meshes
                .entry(mesh_key(mesh))
                .or_insert_with(|| GpuMesh {
                    _source: mesh.clone(),
                    vertices: device.create_buffer_with_data(&BufferInitDescriptor {
                        label: Some("model_vertices"),
                        contents: &mesh.vertex_bytes(),
                        usage: BufferUsages::VERTEX,
                    }),
                    indices: device.create_buffer_with_data(&BufferInitDescriptor {
                        label: Some("model_indices"),
                        contents: &mesh.index_bytes(),
                        usage: BufferUsages::INDEX,
                    }),
                    parts: mesh
                        .parts
                        .iter()
                        .map(|part| part.first_index..part.first_index + part.index_count)
                        .collect(),
                });
        }
        pipeline.mobile_meshes = mobile_meshes;
    }

    // Textures : rangées de nouveau si l'ensemble a changé.
    let layout = pipeline_cache.get_bind_group_layout(&pipeline.textures_layout);
    let reflecting = lighting.reflections != Reflections::Off;
    let mut changed = [false; 4];
    let sets: [(&mut TextureSet, bool, &str, &[Pick]); 4] = [
        (
            &mut pipeline.colors,
            true,
            "couleurs",
            &[|m| m.base_color.as_ref(), |m| m.second_color.as_ref()],
        ),
        (
            &mut pipeline.occlusions,
            true,
            "occlusion ambiante",
            &[|m| m.occlusion.as_ref()],
        ),
        (
            &mut pipeline.reliefs,
            lighting.relief,
            "relief",
            &[|m| m.normals.as_ref()],
        ),
        (
            &mut pipeline.surfaces,
            reflecting,
            "reflets",
            &[|m| m.surface.as_ref()],
        ),
    ];
    for (changed, (set, on, name, picks)) in changed.iter_mut().zip(sets) {
        *changed = set.update(
            (device, queue),
            (&layout, &pipeline.sampler),
            scene,
            fixed_changed,
            on,
            (name, picks),
        );
    }
    if changed.contains(&true) {
        pipeline.texture_generation += 1;
    }
    if changed[2] || changed[3] {
        pipeline.detail_groups.clear();
    }
    let arrays = [
        &pipeline.colors,
        &pipeline.occlusions,
        &pipeline.reliefs,
        &pipeline.surfaces,
    ]
    .map(|set| set.arrays.as_ref().expect("tableaux de textures"));

    // Lots de la carte, rangés de nouveau seulement si nécessaire.
    if pipeline.fixed.as_ref().is_none_or(|cache| {
        cache.scene != fixed_key
            || cache.textures != pipeline.texture_generation
            || cache.opacity != opacity
    }) {
        let mut groups = Groups::default();
        group(&scene.fixed, arrays, opacity, &mut groups);
        pipeline.fixed_generation = pipeline.fixed_generation.wrapping_add(1);
        pipeline.fixed = Some(FixedCache {
            scene: fixed_key,
            textures: pipeline.texture_generation,
            opacity,
            groups,
        });
        pipeline.stats.rebuilds += 1;
    }
    // Ce que la texture des poses peut contenir sur cette carte graphique :
    // au moins 2 048 personnages, de 682 os. Au-delà, pose de référence.
    let mut mobile = Groups {
        pose_limit: device.limits().max_texture_dimension_2d as usize,
        ..Groups::default()
    };
    group(&scene.instances, arrays, opacity, &mut mobile);
    upload_poses(device, queue, pipeline, &mobile.poses);
    let fixed = &pipeline.fixed.as_ref().expect("lots de la carte").groups;

    // Ce que la caméra peut voir.
    let frustum = Frustum::new(
        camera.view_projection(aspect),
        camera.eye,
        camera.target - camera.eye,
    );
    let visible =
        |entry: &Entry| entry.shown != Shown::Shadow && frustum.sees(entry.center, entry.radius);

    // Ceux qui en cachent d'autres : grands à l'écran. Leur profondeur est
    // dessinée d'abord ; ce qui est derrière n'est alors ni éclairé ni texturé.
    // Dans une salle, c'est l'essentiel de l'image. La distance se compte d'un
    // point qui n'avance que par pas : l'ordre, donc le tampon, reste stable.
    let from = (camera.eye / HIDING_STEP).round() * HIDING_STEP;
    let hides = |entry: &Entry| {
        entry.shown == Shown::Everywhere
            && entry.radius >= HIDING * (entry.center.distance(from) - entry.radius).max(1.0)
    };

    // Lots opaques et superposés : carte et mobiles, par (passe, tableau,
    // maillage, partie) pour changer de tableau aussi rarement que possible.
    let mut keys: Vec<(GroupKey, u8)> = fixed
        .batches
        .keys()
        .map(|k| (*k, 0))
        .chain(mobile.batches.keys().map(|k| (*k, 1)))
        .collect();
    keys.sort_unstable();
    let mut batches = Vec::with_capacity(keys.len());
    let mut bytes = Vec::with_capacity(pipeline.bytes.len());
    let mut next = 0u32;
    let mut count = 0usize;
    let mut push =
        |key: GroupKey, entries: &mut dyn Iterator<Item = &Entry>, bytes: &mut Vec<u8>| {
            let start = next;
            let mut hiding = 0;
            for entry in entries {
                if hiding == next - start && hides(entry) {
                    hiding += 1;
                }
                for value in entry.record {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                next += 1;
            }
            if next > start {
                let (pass, array, occlusion, detail, mesh, part) = key;
                batches.push(Batch {
                    overlay: pass > 0,
                    array,
                    occlusion,
                    detail,
                    mesh,
                    part,
                    instances: start..next,
                    hides: next.min(start + hiding),
                });
            }
        };
    for (key, source) in keys {
        let entries = if source == 0 {
            &fixed.batches[&key]
        } else {
            &mobile.batches[&key]
        };
        count += entries.len();
        // Ceux qui cachent d'abord : ils se dessinent en une fois.
        let seen = || entries.iter().filter(|entry| visible(entry));
        let mut seen = seen()
            .filter(|entry| hides(entry))
            .chain(seen().filter(|entry| !hides(entry)));
        push(key, &mut seen, &mut bytes);
    }
    // Translucides visibles, de la plus lointaine à la plus proche.
    let mut translucent: Vec<&(GroupKey, Entry)> = fixed
        .translucent
        .iter()
        .chain(&mobile.translucent)
        .filter(|(_, e)| visible(e))
        .collect();
    count += fixed.translucent.len() + mobile.translucent.len();
    translucent.sort_by(|(_, a), (_, b)| {
        b.center
            .distance_squared(camera.eye)
            .total_cmp(&a.center.distance_squared(camera.eye))
    });
    for (key, entry) in translucent {
        push(*key, &mut std::iter::once(entry), &mut bytes);
    }
    // Groupe 3 de chaque paire de tableaux rencontrée, créé une fois.
    if let (Some(reliefs), Some(surfaces)) = (&pipeline.reliefs.arrays, &pipeline.surfaces.arrays) {
        let layout = pipeline_cache.get_bind_group_layout(&pipeline.detail_layout);
        for batch in &batches {
            let (relief, surface) = batch.detail;
            pipeline
                .detail_groups
                .entry(batch.detail)
                .or_insert_with(|| {
                    device.create_bind_group(
                        "model_details",
                        &layout,
                        &[
                            BindGroupEntry {
                                binding: model::reliefs::BINDING,
                                resource: BindingResource::TextureView(&reliefs.views[relief]),
                            },
                            BindGroupEntry {
                                binding: model::relief_sampler::BINDING,
                                resource: BindingResource::Sampler(&pipeline.sampler),
                            },
                            BindGroupEntry {
                                binding: model::surfaces::BINDING,
                                resource: BindingResource::TextureView(&surfaces.views[surface]),
                            },
                        ],
                    )
                });
        }
    }
    pipeline.batches = batches;

    // Ombre du soleil : pour chaque zone, les surfaces opaques qui la
    // touchent, vues ou non (une ombre vient souvent de hors champ).
    let tile = lighting
        .sun
        .and(lighting.shadows.resolution())
        .map(|side| side.min(device.limits().max_texture_dimension_2d));
    let late = pipeline.shadow_late == 1;
    pipeline.shadow_late = pipeline.shadow_late.saturating_sub(1);
    if pipeline.shadow.resolution != tile.unwrap_or(0) || (late && tile.is_some()) {
        pipeline.shadow = shadow_target(device, tile, pipeline.split_shadows);
        pipeline.shadow_zones = Default::default();
        pipeline.frame_stale = true;
    }
    pipeline.shadow_matrices = None;
    if let (Some(sun), Some(tile)) = (lighting.sun, tile) {
        let matrices = lighting::SHADOW_EXTENTS.map(|extent| {
            lighting::shadow_view_projection(camera.eye, sun.direction(), extent, tile)
        });
        pipeline.shadow_matrices = Some(matrices);
        let zones = pipeline.shadow_zones.iter_mut().zip(matrices);
        for (index, (zone, matrix)) in zones.enumerate() {
            let extent = lighting::SHADOW_EXTENTS[index];
            let key = Some((matrix, pipeline.fixed_generation));
            if zone.key != key {
                zone.key = key;
                *zone.fixed_stale.get_mut() = true;
                pipeline.stats.shadows += 1;
                zone.fixed.fill(fixed, &matrix, extent, tile);
                zone.fixed.upload(device, queue);
            }
            if index < lighting::MOBILE_SHADOW_ZONES
                && zone.mobile.fill(&mobile, &matrix, extent, tile)
            {
                *zone.mobile_stale.get_mut() = true;
                pipeline.stats.mobile_shadows += 1;
            }
        }
    }

    // Ombres des mobiles : à la suite des instances, un seul envoi par image
    // (chaque envoi coûte cher sous GL).
    for zone in &mut pipeline.shadow_zones {
        zone.mobile.base = bytes.len() as u64;
        bytes.extend_from_slice(&zone.mobile.bytes);
    }

    // Textures de projection : rangées quand les lumières changent.
    let lights_key = Arc::as_ptr(&scene.lights) as usize;
    if pipeline
        .projections
        .as_ref()
        .is_none_or(|p| p.lights != lights_key)
    {
        pipeline.projections = Some(build_projections(device, queue, &scene.lights));
        pipeline.frame_stale = true;
    }
    let maps = pipeline
        .lamps
        .maps
        .clone()
        .filter(|_| lighting.lamp_shadows);
    let grid_key = (
        lights_key,
        lighting.light_scale.to_bits(),
        lighting.level,
        maps.as_ref().map_or(0, |maps| Arc::as_ptr(maps) as usize),
    );
    if pipeline
        .light_grid
        .as_ref()
        .is_none_or(|g| g.key != grid_key)
    {
        let layers = pipeline.projections.as_ref().map_or(&[][..], |p| &p.layers);
        pipeline.light_grid = Some(build_light_grid(
            device,
            queue,
            grid_key,
            &scene.lights,
            layers,
            maps.as_deref(),
            lighting,
        ));
        pipeline.frame_stale = true;
    }

    let stats = &mut pipeline.stats;
    stats.instances = count;
    stats.visible = next as usize;
    stats.batches = pipeline.batches.len();
    if !bytes.is_empty() && bytes != pipeline.bytes {
        let needed = bytes.len() as u64;
        if pipeline
            .instances
            .as_ref()
            .is_none_or(|buffer| buffer.size() < needed)
        {
            pipeline.instances = Some(device.create_buffer(&BufferDescriptor {
                label: Some("model_instances"),
                size: needed.next_power_of_two().max(INSTANCE_SIZE * 16),
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &pipeline.instances {
            queue.write_buffer(buffer, 0, &bytes);
        }
        pipeline.bytes = bytes;
        stats.uploads += 1;
    }
    let elapsed = started.elapsed();
    stats.frames += 1;
    stats.time += elapsed;
    stats.longest = stats.longest.max(elapsed);
}

/// Texture des poses : trois texels par matrice, une ligne par personnage.
fn pose_texture(
    device: &RenderDevice,
    [width, height]: [u32; 2],
) -> (bevy::render::render_resource::Texture, TextureView) {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("model_poses"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba32Float,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    (texture, view)
}

/// Écrit les poses dans leur texture, en un seul envoi, si elles ont changé.
/// La texture grandit avec le nombre de personnages et d'os.
fn upload_poses(
    device: &RenderDevice,
    queue: &RenderQueue,
    pipeline: &mut ModelPipeline,
    poses: &[Arc<Pose>],
) {
    let width = poses.iter().map(|pose| pose.len()).max().unwrap_or(0) * POSE_TEXELS;
    let mut bytes = Vec::with_capacity(poses.len() * width * 16);
    for (row, pose) in poses.iter().enumerate() {
        for matrix in pose.iter() {
            let rows = matrix.transpose().to_cols_array();
            bytes.extend(rows[..12].iter().flat_map(|v| v.to_le_bytes()));
        }
        bytes.resize((row + 1) * width * 16, 0);
    }
    if bytes.is_empty() || bytes == pipeline.pose_bytes {
        return;
    }
    let limit = device.limits().max_texture_dimension_2d;
    let size = pipeline.poses.0.size();
    let (columns, rows) = (width as u32, poses.len() as u32);
    if size.width < columns || size.height < rows {
        let grown = |now: u32, needed: u32| now.max(needed.next_power_of_two()).min(limit);
        let size = [grown(size.width, columns), grown(size.height, rows)];
        pipeline.poses = pose_texture(device, size);
        // Les groupes qui la lisent sont à refaire.
        pipeline.frame_stale = true;
        pipeline.shadow_bind_groups.clear();
        for zone in &mut pipeline.shadow_zones {
            *zone.mobile_stale.get_mut() = true;
        }
    }
    queue.write_texture(
        pipeline.poses.0.as_image_copy(),
        &bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width as u32 * 16),
            rows_per_image: None,
        },
        Extent3d {
            width: width as u32,
            height: poses.len() as u32,
            depth_or_array_layers: 1,
        },
    );
    pipeline.pose_bytes = bytes;
}

#[expect(
    clippy::too_many_arguments,
    clippy::type_complexity,
    reason = "système de préparation Bevy"
)]
fn prepare_model(
    mut commands: Commands,
    device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<ModelPipeline>>,
    mut pipeline: ResMut<ModelPipeline>,
    queue: Res<RenderQueue>,
    scene: Res<ModelScene>,
    (camera, opacity, log, pending, lighting, resolution, shader, sky, lamp_shadows): (
        Res<ModelCamera>,
        Res<TranslucentOpacity>,
        Res<RenderStatsLog>,
        Res<RenderPending>,
        Option<Res<Lighting>>,
        Res<Resolution>,
        Res<ModelShader>,
        Res<SkyProbes>,
        Res<LampShadows>,
    ),
    views: Query<(Entity, &ViewTarget, &Msaa, Option<&ModelView>)>,
) {
    let lighting = lighting.map(|l| *l).unwrap_or_default();
    if let Some((_, target, _, _)) = views.iter().next() {
        let size = target.main_texture().size();
        pipeline.aspect = size.width as f32 / size.height.max(1) as f32;
    }
    let aspect = pipeline.aspect;
    if !same_arc(&pipeline.sky.grid, &sky.grid) {
        pipeline.sky = GpuSky::new(&device, &queue, sky.grid.clone());
        pipeline.frame_stale = true;
    }
    if !same_arc(&pipeline.lamps_source, &lamp_shadows.maps) {
        pipeline.lamps = GpuLamps::new(&device, &queue, lamp_shadows.maps.clone());
        pipeline.lamps_source = lamp_shadows.maps.clone();
        pipeline.frame_stale = true;
    }
    upload_scene(
        &device,
        &queue,
        &pipeline_cache,
        &mut pipeline,
        &scene,
        &camera,
        aspect,
        opacity.0,
        &lighting,
    );
    if log.0 {
        let now = std::time::Instant::now();
        let started = *pipeline.stats_started.get_or_insert(now);
        if now - started >= std::time::Duration::from_secs(1) {
            let s = pipeline.stats;
            info!(
                "rendu : préparation {:.2} ms en moyenne ({:.2} ms au plus), \
                 {} fiches visibles sur {}, {} appels de dessin, \
                 {} envois d'instances, {} rangements de la carte, \
                 ombres redessinées : {} de la carte, {} des mobiles",
                s.time.as_secs_f64() * 1000.0 / f64::from(s.frames.max(1)),
                s.longest.as_secs_f64() * 1000.0,
                s.visible,
                s.instances,
                s.batches,
                s.uploads,
                s.rebuilds,
                s.shadows,
                s.mobile_shadows
            );
            pipeline.stats = PrepareStats::default();
            pipeline.stats_started = Some(now);
        }
    }
    if pipeline.batches.is_empty() {
        return;
    }
    if pipeline.bind_group.is_none() || pipeline.frame_stale {
        let projections = &pipeline
            .projections
            .as_ref()
            .expect("textures de projection")
            .view;
        pipeline.bind_group = Some(
            device.create_bind_group(
                "model_frame",
                &pipeline_cache.get_bind_group_layout(&pipeline.layout),
                &[
                    BindGroupEntry {
                        binding: model::frame::BINDING,
                        resource: pipeline.uniform.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: model::poses::BINDING,
                        resource: BindingResource::TextureView(&pipeline.poses.1),
                    },
                    BindGroupEntry {
                        binding: model::projections::BINDING,
                        resource: BindingResource::TextureView(projections),
                    },
                    BindGroupEntry {
                        binding: model::projection_sampler::BINDING,
                        resource: BindingResource::Sampler(&pipeline.sampler),
                    },
                    BindGroupEntry {
                        binding: model::shadow_map::BINDING,
                        resource: BindingResource::TextureView(&pipeline.shadow.view),
                    },
                    BindGroupEntry {
                        binding: model::light_data::BINDING,
                        resource: BindingResource::TextureView(
                            &pipeline
                                .light_grid
                                .as_ref()
                                .expect("grille des lumières")
                                .view,
                        ),
                    },
                    BindGroupEntry {
                        binding: model::shadow_sampler::BINDING,
                        resource: BindingResource::Sampler(&pipeline.shadow_sampler),
                    },
                    BindGroupEntry {
                        binding: model::sky_probes::BINDING,
                        resource: BindingResource::TextureView(&pipeline.sky.view),
                    },
                    BindGroupEntry {
                        binding: model::lamp_shadows::BINDING,
                        resource: BindingResource::TextureView(&pipeline.lamps.view),
                    },
                ],
            ),
        );
        pipeline.frame_stale = false;
    }
    if pipeline.shadow_bind_groups.is_empty() {
        let layout = pipeline_cache.get_bind_group_layout(&pipeline.shadow_layout);
        pipeline.shadow_bind_groups = (0..ZONES as u64)
            .map(|zone| {
                device.create_bind_group(
                    "model_shadow",
                    &layout,
                    &[
                        BindGroupEntry {
                            binding: shadow::sun::BINDING,
                            resource: BindingResource::Buffer(BufferBinding {
                                buffer: &pipeline.shadow_uniform,
                                offset: zone * SHADOW_STRIDE,
                                size: std::num::NonZeroU64::new(shadow::ShadowParams::SIZE as u64),
                            }),
                        },
                        BindGroupEntry {
                            binding: shadow::poses::BINDING,
                            resource: BindingResource::TextureView(&pipeline.poses.1),
                        },
                    ],
                )
            })
            .collect();
    }
    if pipeline.shadow_pipeline.is_none() && pipeline.shadow_matrices.is_some() {
        let descriptor = shadow_pipeline_descriptor(&pipeline);
        pipeline.shadow_pipeline = Some(pipeline_cache.queue_render_pipeline(descriptor));
    }

    let ready = |id| pipeline_cache.get_render_pipeline(id).is_some();
    let mut waiting = false;
    for (entity, target, msaa, current) in &views {
        let reflections = lighting.reflections;
        let full = (
            target.main_texture().size(),
            msaa.samples(),
            *resolution,
            reflections,
        );
        let format = target.main_texture_format();
        if let Some(view) = current.filter(|v| v.key.format == format && v.full == full) {
            waiting |= !ready(view.pipeline)
                || !ready(view.overlay)
                || !ready(view.depth_first)
                || view.reduced.as_ref().is_some_and(|r| !ready(r.pipeline));
            continue;
        }
        let scaled = resolution.scaled(full.0);
        let (size, samples) = scaled.map_or((full.0, full.1), |size| (size, resolution.samples()));
        let key = ModelKey {
            format,
            samples,
            overlay: false,
            depth: false,
            reflections,
        };
        let id = pipelines.specialize(&pipeline_cache, &pipeline, key);
        let overlay = pipelines.specialize(
            &pipeline_cache,
            &pipeline,
            ModelKey {
                overlay: true,
                ..key
            },
        );
        let depth_first =
            pipelines.specialize(&pipeline_cache, &pipeline, ModelKey { depth: true, ..key });
        // Autre réglage pour la même cible : l'ancien rendu reste à l'écran
        // tant que les shaders du nouveau se compilent, au lieu d'une image
        // sans décor.
        let upscale = scaled.map(|_| {
            *pipeline
                .upscale_pipelines
                .entry((format, full.1))
                .or_insert_with(|| {
                    let shader = shader.upscale.clone();
                    resolution::upscale_pipeline(&pipeline_cache, shader, format, full.1)
                })
        });
        let all_ready =
            ready(id) && ready(overlay) && ready(depth_first) && upscale.is_none_or(ready);
        waiting |= !all_ready;
        if !all_ready
            && current.is_some_and(|view| {
                view.key.format == format && (view.full.0, view.full.1) == (full.0, full.1)
            })
        {
            continue;
        }
        let reduced = scaled.zip(upscale).map(|(size, upscale)| {
            Reduced::new(&device, &pipeline_cache, upscale, &resolution, size, format)
        });
        let depth = device
            .create_texture(&TextureDescriptor {
                label: Some("model_depth"),
                size,
                mip_level_count: 1,
                sample_count: key.samples,
                dimension: TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&TextureViewDescriptor::default());
        // Les ombres s'y copient sur les autres systèmes, qui n'ont pas ce défaut.
        if !pipeline.split_shadows {
            pipeline.shadow_late = SHADOW_DELAY;
        }
        commands.entity(entity).insert(ModelView {
            pipeline: id,
            overlay,
            depth_first,
            key,
            depth,
            full,
            reduced,
        });
    }
    pending.set(waiting);
}

#[expect(clippy::type_complexity, reason = "système de dessin Bevy")]
fn draw_model(
    view: ViewQuery<(&ViewTarget, &ModelView)>,
    pipeline_cache: Res<PipelineCache>,
    pipeline: Res<ModelPipeline>,
    camera: Res<ModelCamera>,
    (lift, lighting, background, sky): (
        Option<Res<DecalLift>>,
        Option<Res<Lighting>>,
        Option<Res<ClearColor>>,
        Res<SkyProbes>,
    ),
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    let (target, model_view) = view.into_inner();
    let (Some(instances), Some(bind_group), Some(arrays), Some(occlusions)) = (
        &pipeline.instances,
        &pipeline.bind_group,
        &pipeline.colors.arrays,
        &pipeline.occlusions.arrays,
    ) else {
        return;
    };
    if pipeline.batches.is_empty() {
        return;
    }
    let (Some(render_pipeline), Some(overlay_pipeline), Some(depth_first)) = (
        pipeline_cache.get_render_pipeline(model_view.pipeline),
        pipeline_cache.get_render_pipeline(model_view.overlay),
        pipeline_cache.get_render_pipeline(model_view.depth_first),
    ) else {
        return; // pipelines encore en compilation
    };
    let reduced = model_view.reduced.as_ref();

    let (size, ..) = model_view.full;
    let view_projection = camera.view_projection(size.width as f32 / size.height.max(1) as f32);
    let lighting = lighting.map(|l| *l).unwrap_or_default();

    // Ombre du soleil : dessinée avant la passe, si tout est prêt.
    let mut shadowed = false;
    if let (Some(matrices), Some(id)) = (&pipeline.shadow_matrices, pipeline.shadow_pipeline)
        && let Some(shadow_pipeline) = pipeline_cache.get_render_pipeline(id)
    {
        let zones = pipeline.shadow_zones.iter().zip(matrices);
        for (index, (zone, matrix)) in zones.enumerate() {
            let (Some(layer), Some(group)) = (
                pipeline.shadow.layers.get(index),
                pipeline.shadow_bind_groups.get(index),
            ) else {
                continue;
            };
            use std::sync::atomic::Ordering::Relaxed;
            let fixed = zone.fixed_stale.swap(false, Relaxed);
            let mobile = zone.mobile_stale.swap(false, Relaxed);
            if !fixed && !mobile {
                continue;
            }
            // La vue du soleil ne change qu'avec la carte à redessiner.
            if fixed {
                let columns = matrix.to_cols_array_2d();
                let params = shadow::ShadowParams {
                    view_proj_col0: columns[0],
                    view_proj_col1: columns[1],
                    view_proj_col2: columns[2],
                    view_proj_col3: columns[3],
                };
                queue.write_buffer(
                    &pipeline.shadow_uniform,
                    index as u64 * SHADOW_STRIDE,
                    &params.to_bytes(),
                );
            }
            let draw = |encoder: &mut wgpu::CommandEncoder,
                        view: &TextureView,
                        load,
                        casters: &[&Casters]| {
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("model_shadow"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view,
                        depth_ops: Some(Operations {
                            load,
                            store: StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(shadow_pipeline);
                pass.set_bind_group(shadow::sun::GROUP, group, &[]);
                for casters in casters {
                    casters.draw(&mut pass, &pipeline.meshes, pipeline.instances.as_ref());
                }
            };
            let encoder = ctx.command_encoder();
            let scenery = pipeline
                .shadow
                .scenery
                .as_ref()
                .and_then(|s| Some((&s.texture, s.layers.get(index)?)));
            let Some((texture, kept)) = scenery else {
                draw(
                    encoder,
                    layer,
                    LoadOp::Clear(1.0),
                    &[&zone.fixed, &zone.mobile],
                );
                continue;
            };
            if fixed {
                draw(encoder, kept, LoadOp::Clear(1.0), &[&zone.fixed]);
            }
            let side = pipeline.shadow.resolution;
            let origin = Origin3d {
                x: 0,
                y: 0,
                z: index as u32,
            };
            let place = |texture| TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin,
                aspect: TextureAspect::All,
            };
            encoder.copy_texture_to_texture(
                place(texture),
                place(&pipeline.shadow.texture),
                Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
            );
            if !zone.mobile.batches.is_empty() {
                draw(encoder, layer, LoadOp::Load, &[&zone.mobile]);
            }
        }
        shadowed = true;
    }

    let params = frame_params(
        &camera,
        view_projection,
        pipeline.light_grid.as_ref().map(|g| &g.grid),
        pipeline
            .sky
            .grid
            .as_deref()
            .filter(|_| lighting.sky)
            .map(|grid| (grid, sky.offset)),
        &lighting,
        pipeline
            .shadow_matrices
            .filter(|_| shadowed)
            .map(|matrices| (matrices, pipeline.shadow.resolution)),
        lift.map_or(DecalLift::default().0, |l| l.0),
    );
    // Une seule vue dessine un modèle pour l'instant : un tampon partagé suffit.
    queue.write_buffer(&pipeline.uniform, 0, &params.to_bytes());

    {
        let mut pass = ctx
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some("model_depth"),
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &model_view.depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(0.0),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..default()
            });
        pass.set_pipeline(depth_first);
        pass.set_bind_group(model::frame::GROUP, bind_group, &[]);
        let mut bound_mesh = None;
        for batch in pipeline.batches.iter().filter(|batch| !batch.overlay) {
            let Some(mesh) = pipeline.meshes.get(&batch.mesh) else {
                continue;
            };
            let indices = mesh.parts.get(batch.part).filter(|r| !r.is_empty());
            let hiding = batch.hides - batch.instances.start;
            let Some(indices) = indices.filter(|_| hiding > 0) else {
                continue;
            };
            if bound_mesh != Some(batch.mesh) {
                pass.set_vertex_buffer(0, (*mesh.vertices).slice(..));
                pass.set_index_buffer((*mesh.indices).slice(..), IndexFormat::Uint32);
                bound_mesh = Some(batch.mesh);
            }
            let start = u64::from(batch.instances.start) * INSTANCE_SIZE;
            let end = u64::from(batch.hides) * INSTANCE_SIZE;
            pass.set_vertex_buffer(1, (**instances).slice(start..end));
            pass.draw_indexed(indices.clone(), 0, 0..hiding);
        }
    }

    let color_attachments = [Some(match reduced {
        Some(reduced) => reduced.attachment(background.map_or(Color::BLACK, |c| c.0)),
        None => target.get_color_attachment(),
    })];
    let mut pass = ctx
        .command_encoder()
        .begin_render_pass(&RenderPassDescriptor {
            label: Some("model"),
            color_attachments: &color_attachments,
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &model_view.depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(model::frame::GROUP, bind_group, &[]);
    let (mut bound_array, mut bound_occlusion, mut bound_detail) = (None, None, None);
    let (mut bound_mesh, mut overlays) = (None, false);
    for batch in &pipeline.batches {
        if batch.overlay && !overlays {
            pass.set_pipeline(overlay_pipeline);
            overlays = true;
        }
        let (Some(mesh), Some(textures)) = (
            pipeline.meshes.get(&batch.mesh),
            arrays.bind_groups.get(batch.array),
        ) else {
            continue;
        };
        let Some(indices) = mesh.parts.get(batch.part).filter(|r| !r.is_empty()) else {
            continue;
        };
        let Some(occlusion) = occlusions.bind_groups.get(batch.occlusion) else {
            continue;
        };
        let Some(detail) = pipeline.detail_groups.get(&batch.detail) else {
            continue;
        };
        if bound_array != Some(batch.array) {
            pass.set_bind_group(model::base_colors::GROUP, textures, &[]);
            bound_array = Some(batch.array);
        }
        if bound_occlusion != Some(batch.occlusion) {
            pass.set_bind_group(model::occlusions::GROUP, occlusion, &[]);
            bound_occlusion = Some(batch.occlusion);
        }
        if bound_detail != Some(batch.detail) {
            pass.set_bind_group(model::reliefs::GROUP, detail, &[]);
            bound_detail = Some(batch.detail);
        }
        if bound_mesh != Some(batch.mesh) {
            pass.set_vertex_buffer(0, (*mesh.vertices).slice(..));
            pass.set_index_buffer((*mesh.indices).slice(..), IndexFormat::Uint32);
            bound_mesh = Some(batch.mesh);
        }
        // Les instances du lot sont désignées par le décalage du tampon,
        // pas par `first_instance` : rien ne dépend d'une fonction
        // optionnelle (GL, WebGPU sans `indirect-first-instance`).
        let start = u64::from(batch.instances.start) * INSTANCE_SIZE;
        let end = u64::from(batch.instances.end) * INSTANCE_SIZE;
        pass.set_vertex_buffer(1, (**instances).slice(start..end));
        pass.draw_indexed(indices.clone(), 0, 0..batch.instances.len() as u32);
    }
    drop(pass);
    if let Some(reduced) = reduced {
        reduced.upscale(&mut ctx, &pipeline_cache, target);
    }
}

/// Paramètres de la passe pour une image : vue, soleil, ambiance,
/// occlusion, ombre et lumières de la carte retenues pour cette vue.
fn frame_params(
    camera: &ModelCamera,
    view_projection: Mat4,
    grid: Option<&lighting::LightGrid>,
    sky: Option<(&SkyGrid, f32)>,
    lighting: &Lighting,
    shadow: Option<([Mat4; ZONES], u32)>,
    decal_lift: f32,
) -> model::FrameParams {
    let columns = view_projection.to_cols_array_2d();
    let shadow_side = shadow.map_or(1, |(_, side)| side.max(1)) as f32;
    // Sans soleil fixe : lumière liée à la caméra (visionneuse).
    let toward_light = match lighting.sun {
        Some(sun) => sun.direction(),
        None => ((camera.eye - camera.target).normalize_or(Vec3::Z) + Vec3::new(0.3, 0.8, 0.0))
            .normalize(),
    };
    let [r, g, b] = lighting::SUN_COLOR;
    let mut params = model::FrameParams {
        view_proj_col0: columns[0],
        view_proj_col1: columns[1],
        view_proj_col2: columns[2],
        view_proj_col3: columns[3],
        light_direction: toward_light
            .extend(if shadow.is_some() { 1.0 } else { 0.0 })
            .to_array(),
        light_color: [r, g, b, lighting::AMBIENT],
        // w : avancée des décalques vers l'œil.
        eye: camera.eye.extend(decal_lift).to_array(),
        ..Default::default()
    };
    if let Some((matrices, _)) = shadow {
        for (zone, matrix) in matrices.iter().enumerate() {
            params.shadow_cols[zone * 4..zone * 4 + 4].copy_from_slice(&matrix.to_cols_array_2d());
        }
        // Un texel et demi de la zone, dans le monde.
        params.shadow_offsets =
            lighting::SHADOW_EXTENTS.map(|extent| 1.5 * 2.0 * extent / shadow_side);
    }
    if let Some(grid) = grid.filter(|g| g.first_cell > 0) {
        params.light_grid = grid.origin.extend(1.0 / grid.cell).to_array();
        let [x, y, z] = grid.size.map(|n| n as f32);
        params.light_grid_size = [x, y, z, grid.first_cell as f32];
    }
    params.sky_grid_size[3] = 1.0;
    if let Some((grid, offset)) = sky {
        let origin = grid.origin + Vec3::Y * offset;
        params.sky_grid = origin.extend(1.0 / grid.cell).to_array();
        params.sky_grid_size = grid.size.as_vec3().extend(lighting::INDOOR).to_array();
    }
    params.settings = [
        if lighting.occlusion { 1.0 } else { 0.0 },
        0.0,
        // Texel de la carte d'ombre, en coordonnées 0..1.
        1.0 / shadow_side,
        0.0,
    ];
    params
}

#[cfg(test)]
mod culling_tests {
    use super::*;

    #[test]
    fn frustum_keeps_what_the_camera_sees() {
        let camera = ModelCamera {
            eye: Vec3::ZERO,
            target: Vec3::NEG_Z,
            ..ModelCamera::default()
        };
        let frustum = Frustum::new(camera.view_projection(1.0), camera.eye, camera.target);
        assert!(frustum.sees(Vec3::new(0.0, 0.0, -10.0), 0.5), "devant");
        assert!(!frustum.sees(Vec3::new(0.0, 0.0, 10.0), 0.5), "derrière");
        assert!(
            !frustum.sees(Vec3::new(50.0, 0.0, -10.0), 0.5),
            "à droite, hors champ"
        );
        assert!(
            frustum.sees(Vec3::new(4.0, 0.0, -10.0), 1.0),
            "au bord, sphère à cheval"
        );
        assert!(
            frustum.sees(Vec3::new(0.0, 0.0, 1.0), 2.0),
            "autour de l'œil"
        );
    }

    #[test]
    fn bounding_sphere_follows_scale_and_position() {
        let mesh = Arc::new(ModelMesh {
            bounds: [[-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]],
            ..Default::default()
        });
        let instance = ModelInstance::new(
            mesh,
            Mat4::from_scale_rotation_translation(Vec3::splat(2.0), Quat::IDENTITY, Vec3::X * 5.0),
        );
        let (center, radius) = bounding_sphere(&instance);
        assert!((center - Vec3::X * 5.0).length() < 1e-5);
        assert!((radius - 2.0 * 3f32.sqrt()).abs() < 1e-5);
    }
}
