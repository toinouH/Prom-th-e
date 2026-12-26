// SPDX-License-Identifier: MIT
//! Menu des réglages graphiques, ouvert et fermé par Échap.
//!
//! Le jeu continue derrière, à droite du panneau : chaque changement se voit
//! tout de suite. Les lignes viennent de [`Row`] ; ce fichier ne s'occupe que
//! de l'affichage, de la souris et de l'enregistrement dans `promethee.toml`.
//!
//! Le panneau n'existe que menu ouvert : fermé, il ne coûte rien.

use bevy::app::AppExit;
use bevy::image::TextureAtlasPlugin;
use bevy::input_focus::tab_navigation::{TabGroup, TabIndex, TabNavigationPlugin};
use bevy::input_focus::{InputFocus, InputFocusVisible};
use bevy::picking::PickingSettings;
use bevy::picking::hover::Hovered;
use bevy::prelude::*;
use bevy::render::{Extract, ExtractSchedule, RenderApp};
use bevy::sprite_render::{SpriteAssetEvents, extract_sprite_events};
use bevy::text::FontSize;
use bevy::ui::UiSystems;
use bevy::ui_render::RenderUiSystems;
use bevy::ui_widgets::{
    Activate, Button, ScrollArea, Slider, SliderRange, SliderStep, SliderThumb, SliderValue,
    TrackClick, ValueChange,
};
use bevy::window::{CursorOptions, PrimaryWindow};

use crate::config::Graphics;
use crate::sandbox::{self, Input};
use crate::settings::{self, Row};

const PANEL: Color = Color::srgba(0.035, 0.05, 0.08, 0.93);
const BUTTON: Color = Color::srgb(0.11, 0.14, 0.20);
const BUTTON_HOVER: Color = Color::srgb(0.18, 0.23, 0.32);
const CHOSEN: Color = Color::srgb(0.98, 0.62, 0.15);
const CHOSEN_HOVER: Color = Color::srgb(1.0, 0.71, 0.32);
const FOCUS: Color = Color::srgb(0.75, 0.88, 1.0);
const TEXT: Color = Color::srgb(0.92, 0.94, 0.97);
const TEXT_DIM: Color = Color::srgb(0.62, 0.68, 0.77);
const TEXT_CHOSEN: Color = Color::srgb(0.09, 0.06, 0.02);

/// Hauteur de fenêtre pour laquelle le panneau est dessiné ; ailleurs, il
/// change d'échelle.
const DESIGN_HEIGHT: f32 = 1080.0;
/// Échelle minimale : en dessous, le texte devient illisible (le panneau
/// défile à la place).
const MIN_SCALE: f32 = 0.65;

/// État du menu.
#[derive(Resource, Debug, Default)]
pub struct Menu {
    pub open: bool,
    /// Un réglage a changé dans le menu depuis le dernier enregistrement.
    unsaved: bool,
    /// Images pendant lesquelles l'interface de Bevy tourne encore.
    awake: u8,
    /// Interface de jeu affichée : celle de Bevy ne dort jamais.
    pub in_game: bool,
}

/// Images laissées à Bevy après la fermeture pour oublier le panneau.
const LAST_FRAMES: u8 = 4;

/// Allège l'interface de Bevy, qui coûterait sinon du temps de processeur à
/// chaque image, menu fermé compris.
fn lighten(app: &mut App) {
    app.configure_sets(
        PostUpdate,
        (
            UiSystems::Prepare,
            UiSystems::Propagate,
            UiSystems::Content,
            UiSystems::Layout,
            UiSystems::PostLayout,
            UiSystems::Stack,
        )
            .run_if(|menu: Res<Menu>| menu.in_game || menu.awake > 0),
    );
    if !app.is_plugin_added::<TextureAtlasPlugin>() {
        app.add_plugins(TextureAtlasPlugin);
    }
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render
            // Sans vue d'interface, sa passe ne s'exécute pas non plus.
            .configure_sets(
                ExtractSchedule,
                RenderUiSystems::ExtractCameraViews
                    .run_if(|menu: Extract<Res<Menu>>| menu.in_game || menu.awake > 0),
            )
            // `main` retire le moteur de sprites ; l'interface n'en lit que
            // la liste des images changées (les lettres du texte).
            .init_resource::<SpriteAssetEvents>()
            .add_systems(ExtractSchedule, extract_sprite_events);
    }
}

/// Polices embarquées : celle de Bevy n'a pas les accents.
#[derive(Resource)]
pub struct Fonts {
    pub regular: Handle<Font>,
    pub bold: Handle<Font>,
}

#[derive(Component)]
struct Panel;

/// Bouton d'un choix : la ligne et le rang du choix.
#[derive(Component, Clone, Copy)]
struct Choice(Row, usize);

/// Curseur d'une ligne, ou texte de sa valeur.
#[derive(Component, Clone, Copy)]
struct Gauge(Row);

#[derive(Component, Clone, Copy)]
struct GaugeText(Row);

#[derive(Component)]
struct FpsText;

#[derive(Component, Clone, Copy, PartialEq, Eq)]
enum Action {
    Resume,
    Quit,
}

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        let mut fonts = app.world_mut().resource_mut::<Assets<Font>>();
        let mut font = |bytes: &[u8]| fonts.add(Font::from_bytes(bytes.to_vec()));
        let fonts = Fonts {
            regular: font(include_bytes!("../assets/fonts/FiraSans-Regular.ttf")),
            bold: font(include_bytes!("../assets/fonts/FiraSans-Bold.ttf")),
        };
        if !app.is_plugin_added::<TabNavigationPlugin>() {
            app.add_plugins(TabNavigationPlugin);
        }
        lighten(app);
        app.insert_resource(fonts)
            .init_resource::<Menu>()
            .add_observer(on_activate)
            .add_observer(on_slide)
            .add_systems(
                Update,
                (
                    toggle,
                    settings::shortcuts,
                    show,
                    (paint_buttons, paint_focus, paint_gauges, show_fps),
                    settings::apply,
                )
                    .chain(),
            )
            .add_systems(Last, store);
    }
}

/// Échap ouvre le menu et libère la souris, ou le ferme et la reprend.
fn toggle(
    keys: Res<ButtonInput<KeyCode>>,
    mut menu: ResMut<Menu>,
    mut input: ResMut<Input>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
) {
    if keys.just_pressed(KeyCode::Escape) {
        menu.open = !menu.open;
        sandbox::set_captured(!menu.open, &mut input, &mut cursors);
    }
}

fn on_activate(
    event: On<Activate>,
    (choices, actions): (Query<&Choice>, Query<&Action>),
    mut menu: ResMut<Menu>,
    mut graphics: ResMut<Graphics>,
    mut input: ResMut<Input>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
    mut exit: MessageWriter<AppExit>,
) {
    if let Ok(Choice(row, index)) = choices.get(event.entity) {
        change(&mut menu, &mut graphics, |graphics| {
            row.choose(graphics, *index);
        });
    }
    match actions.get(event.entity) {
        Ok(Action::Resume) => {
            menu.open = false;
            sandbox::set_captured(true, &mut input, &mut cursors);
        }
        Ok(Action::Quit) => {
            exit.write(AppExit::Success);
        }
        Err(_) => {}
    }
}

fn on_slide(
    event: On<ValueChange<f32>>,
    gauges: Query<&Gauge>,
    mut menu: ResMut<Menu>,
    mut graphics: ResMut<Graphics>,
) {
    if let Ok(Gauge(row)) = gauges.get(event.source) {
        change(&mut menu, &mut graphics, |graphics| {
            row.set_value(graphics, event.value);
        });
    }
}

/// Modifie les réglages ; rien n'est signalé si la valeur était déjà là.
fn change(menu: &mut Menu, graphics: &mut ResMut<Graphics>, edit: impl FnOnce(&mut Graphics)) {
    let mut next = (**graphics).clone();
    edit(&mut next);
    if graphics.set_if_neq(next) {
        menu.unsaved = true;
    }
}

/// Crée ou retire le panneau, à l'échelle de la fenêtre.
fn show(
    mut commands: Commands,
    (mut menu, fonts, graphics): (ResMut<Menu>, Res<Fonts>, Res<Graphics>),
    panels: Query<Entity, With<Panel>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    (mut scale, mut picking): (ResMut<UiScale>, ResMut<PickingSettings>),
    (mut focus, mut focus_visible): (ResMut<InputFocus>, ResMut<InputFocusVisible>),
) {
    menu.awake = if menu.open {
        LAST_FRAMES
    } else {
        menu.awake.saturating_sub(1)
    };
    // Menu fermé, rien à survoler ni à cliquer : la recherche de ce qui est
    // sous la souris s'arrête.
    if picking.is_enabled != menu.open {
        picking.is_enabled = menu.open;
    }
    if (menu.open || menu.in_game)
        && let Ok(window) = windows.single()
    {
        let wanted = (window.height() / DESIGN_HEIGHT).max(MIN_SCALE);
        if (scale.0 - wanted).abs() > 1e-3 {
            scale.0 = wanted;
        }
    }
    match (menu.open, panels.iter().next()) {
        (true, None) => spawn_panel(&mut commands, &fonts, &graphics),
        (false, Some(panel)) => {
            commands.entity(panel).despawn();
            // Sinon Espace, en jeu, irait encore au dernier bouton.
            focus.clear();
            focus_visible.0 = false;
        }
        _ => {}
    }
}

fn label(text: impl Into<String>, font: &Handle<Font>, size: f32, color: Color) -> impl Bundle {
    (
        Text::new(text),
        TextFont {
            font: font.into(),
            font_size: FontSize::Px(size),
            ..default()
        },
        TextColor(color),
    )
}

fn button_node() -> impl Bundle {
    (
        Button,
        Hovered::default(),
        TabIndex(0),
        BorderColor::all(Color::NONE),
        BackgroundColor(BUTTON),
    )
}

fn spawn_panel(commands: &mut Commands, fonts: &Fonts, graphics: &Graphics) {
    let panel = Node {
        position_type: PositionType::Absolute,
        left: px(0),
        top: px(0),
        bottom: px(0),
        width: px(780),
        max_width: percent(100),
        flex_direction: FlexDirection::Column,
        padding: UiRect::axes(px(36), px(28)),
        row_gap: px(18),
        ..default()
    };
    commands
        .spawn((Panel, panel, BackgroundColor(PANEL), TabGroup::modal()))
        .with_children(|panel| {
            panel
                .spawn(Node {
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Baseline,
                    flex_shrink: 0.0,
                    ..default()
                })
                .with_children(|header| {
                    header.spawn(label("Réglages graphiques", &fonts.bold, 34.0, TEXT));
                    header.spawn((FpsText, label("", &fonts.regular, 20.0, TEXT_DIM)));
                });
            panel
                .spawn((
                    ScrollArea,
                    Node {
                        flex_direction: FlexDirection::Column,
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_height: px(0),
                        row_gap: px(9),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                ))
                .with_children(|list| {
                    for (title, rows) in Row::SECTIONS {
                        list.spawn((
                            Node {
                                margin: UiRect::top(px(10)),
                                flex_shrink: 0.0,
                                ..default()
                            },
                            label(title, &fonts.bold, 20.0, CHOSEN),
                        ));
                        for row in rows {
                            spawn_row(list, *row, fonts, graphics);
                        }
                    }
                });
            panel
                .spawn(Node {
                    column_gap: px(12),
                    flex_shrink: 0.0,
                    ..default()
                })
                .with_children(|footer| {
                    for (action, text) in [
                        (Action::Resume, "Reprendre (Échap)"),
                        (Action::Quit, "Quitter le jeu"),
                    ] {
                        footer.spawn((
                            action,
                            button_node(),
                            Node {
                                padding: UiRect::axes(px(22), px(11)),
                                border: UiRect::all(px(2)),
                                border_radius: BorderRadius::all(px(6)),
                                ..default()
                            },
                            children![label(text, &fonts.bold, 20.0, TEXT)],
                        ));
                    }
                });
        });
}

fn spawn_row(list: &mut ChildSpawnerCommands, row: Row, fonts: &Fonts, graphics: &Graphics) {
    list.spawn(Node {
        align_items: AlignItems::Center,
        justify_content: JustifyContent::SpaceBetween,
        column_gap: px(16),
        min_height: px(44),
        flex_shrink: 0.0,
        ..default()
    })
    .with_children(|line| {
        line.spawn((
            Node {
                flex_shrink: 1.0,
                ..default()
            },
            label(row.label(), &fonts.regular, 20.0, TEXT),
        ));
        let mut control = line.spawn(Node {
            width: px(450),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            column_gap: px(4),
            ..default()
        });
        match row.range() {
            None => {
                control.with_children(|control| {
                    for (index, option) in row.options().iter().enumerate() {
                        control.spawn((
                            Choice(row, index),
                            button_node(),
                            Node {
                                flex_grow: 1.0,
                                justify_content: JustifyContent::Center,
                                padding: UiRect::axes(px(8), px(7)),
                                border: UiRect::all(px(2)),
                                border_radius: BorderRadius::all(px(5)),
                                ..default()
                            },
                            children![label(*option, &fonts.bold, 17.0, TEXT)],
                        ));
                    }
                });
            }
            Some(range) => {
                control.with_children(|control| {
                    control.spawn((
                        Gauge(row),
                        Slider {
                            track_click: TrackClick::Snap,
                            ..default()
                        },
                        SliderValue(row.value(graphics)),
                        SliderRange::new(range.min, range.max),
                        SliderStep(range.step),
                        Hovered::default(),
                        TabIndex(0),
                        BorderColor::all(Color::NONE),
                        Node {
                            flex_grow: 1.0,
                            height: px(30),
                            border: UiRect::all(px(2)),
                            border_radius: BorderRadius::all(px(5)),
                            align_items: AlignItems::Center,
                            ..default()
                        },
                        children![
                            (
                                Node {
                                    width: percent(100),
                                    height: px(6),
                                    border_radius: BorderRadius::all(px(3)),
                                    ..default()
                                },
                                BackgroundColor(BUTTON_HOVER),
                            ),
                            (
                                // Raccourci de la largeur du bouton : sa
                                // place s'écrit alors en pour cent.
                                Node {
                                    position_type: PositionType::Absolute,
                                    left: px(0),
                                    right: px(20),
                                    top: px(3),
                                    bottom: px(3),
                                    ..default()
                                },
                                children![(
                                    SliderThumb,
                                    Node {
                                        position_type: PositionType::Absolute,
                                        width: px(20),
                                        height: px(20),
                                        border_radius: BorderRadius::MAX,
                                        ..default()
                                    },
                                    BackgroundColor(CHOSEN),
                                )],
                            ),
                        ],
                    ));
                    control.spawn((
                        GaugeText(row),
                        Node {
                            width: px(64),
                            margin: UiRect::left(px(12)),
                            ..default()
                        },
                        label(row.text(graphics), &fonts.regular, 20.0, TEXT),
                    ));
                });
            }
        }
    });
}

/// Bouton du menu : un choix ou une action.
type MenuButton = Or<(With<Choice>, With<Action>)>;

/// Couleur des boutons, d'après les réglages : qu'ils viennent du menu ou des
/// touches.
fn paint_buttons(
    graphics: Res<Graphics>,
    mut buttons: Query<(&Hovered, &mut BackgroundColor, &Children, Option<&Choice>), MenuButton>,
    mut colors: Query<&mut TextColor>,
) {
    for (hovered, mut background, parts, choice) in &mut buttons {
        let chosen =
            choice.is_some_and(|Choice(row, index)| row.selected(&graphics) == Some(*index));
        let (fill, text) = match (chosen, hovered.get()) {
            (true, false) => (CHOSEN, TEXT_CHOSEN),
            (true, true) => (CHOSEN_HOVER, TEXT_CHOSEN),
            (false, false) => (BUTTON, TEXT),
            (false, true) => (BUTTON_HOVER, TEXT),
        };
        background.set_if_neq(BackgroundColor(fill));
        for part in parts {
            if let Ok(mut color) = colors.get_mut(*part) {
                color.set_if_neq(TextColor(text));
            }
        }
    }
}

/// Cadre du contrôle choisi au clavier (Tab).
fn paint_focus(
    focus: Res<InputFocus>,
    visible: Res<InputFocusVisible>,
    mut borders: Query<(Entity, &mut BorderColor), With<TabIndex>>,
) {
    for (entity, mut border) in &mut borders {
        let focused = visible.0 && focus.get() == Some(entity);
        border.set_if_neq(BorderColor::all(if focused { FOCUS } else { Color::NONE }));
    }
}

/// Place des curseurs et texte de leur valeur.
fn paint_gauges(
    mut commands: Commands,
    graphics: Res<Graphics>,
    gauges: Query<(Entity, &Gauge, &SliderValue, &SliderRange)>,
    children: Query<&Children>,
    mut thumbs: Query<&mut Node, With<SliderThumb>>,
    mut texts: Query<(&GaugeText, &mut Text)>,
) {
    for (entity, Gauge(row), shown, range) in &gauges {
        let value = SliderValue(row.value(&graphics));
        if *shown != value {
            commands.entity(entity).insert(value);
        }
        let place = percent(range.thumb_position(value.0).clamp(0.0, 1.0) * 100.0);
        for child in children.iter_descendants(entity) {
            if let Ok(mut thumb) = thumbs.get_mut(child)
                && thumb.left != place
            {
                thumb.left = place;
            }
        }
    }
    for (GaugeText(row), mut text) in &mut texts {
        let value = row.text(&graphics);
        if text.0 != value {
            text.0 = value;
        }
    }
}

/// Images par seconde, moyennées sur une demi-seconde.
fn show_fps(
    time: Res<Time<Real>>,
    mut sample: Local<(f32, u32)>,
    mut texts: Query<&mut Text, With<FpsText>>,
) {
    sample.0 += time.delta_secs();
    sample.1 += 1;
    if sample.0 < 0.5 {
        return;
    }
    let fps = sample.1 as f32 / sample.0;
    *sample = (0.0, 0);
    for mut text in &mut texts {
        text.0 = format!("{fps:.0} images par seconde");
    }
}

/// Enregistre à la fermeture du menu, ou du jeu menu ouvert, ce que le joueur
/// a changé dans le menu.
fn store(mut menu: ResMut<Menu>, graphics: Res<Graphics>, mut exits: MessageReader<AppExit>) {
    let leaving = exits.read().count() > 0;
    if !menu.unsaved || (menu.open && !leaving) {
        return;
    }
    menu.unsaved = false;
    #[cfg(not(target_arch = "wasm32"))]
    match crate::config::path() {
        Some(path) => match crate::config::save(&path, &graphics) {
            Ok(()) => info!("réglages enregistrés : {}", path.display()),
            Err(error) => error!("réglages non enregistrés : {} : {error}", path.display()),
        },
        None => error!("réglages non enregistrés : emplacement inconnu"),
    }
    #[cfg(target_arch = "wasm32")]
    let _ = graphics;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Client sans fenêtre ni carte graphique, avec le seul menu.
    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Font>()
            .add_message::<AppExit>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<InputFocus>()
            .init_resource::<InputFocusVisible>()
            .init_resource::<UiScale>()
            .init_resource::<PickingSettings>()
            .init_resource::<Input>()
            .insert_resource(Graphics::default())
            .insert_resource(Graphics::default().lighting(true))
            .insert_resource(Graphics::default().resolution())
            .add_plugins(MenuPlugin);
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        app.update();
        app
    }

    fn escape(app: &mut App) {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(KeyCode::Escape);
        app.update();
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.reset_all();
    }

    fn panels(app: &mut App) -> usize {
        let mut query = app.world_mut().query_filtered::<(), With<Panel>>();
        query.iter(app.world()).count()
    }

    #[test]
    fn escape_opens_and_closes_the_panel() {
        let mut app = app();
        app.world_mut().resource_mut::<Input>().captured = true;
        assert_eq!(panels(&mut app), 0);
        escape(&mut app);
        assert_eq!(panels(&mut app), 1);
        assert!(!app.world().resource::<Input>().captured);
        app.update();
        assert_eq!(panels(&mut app), 1, "un seul panneau");
        escape(&mut app);
        assert_eq!(panels(&mut app), 0);
        assert!(app.world().resource::<Input>().captured);
        for _ in 0..LAST_FRAMES {
            app.update();
        }
        assert_eq!(app.world().resource::<Menu>().awake, 0);
    }

    #[test]
    fn a_choice_reaches_the_renderer() {
        let mut app = app();
        escape(&mut app);
        let mut choices = app.world_mut().query::<(Entity, &Choice)>();
        let (entity, _) = choices
            .iter(app.world())
            .find(|(_, choice)| choice.0 == Row::Shadows && choice.1 == 0)
            .unwrap();
        app.world_mut().trigger(Activate { entity });
        app.update();
        let lighting = app.world().resource::<client_render::Lighting>();
        assert_eq!(lighting.shadows, client_render::ShadowQuality::Off);
        assert!(app.world().resource::<Menu>().unsaved);
        let mut colors = app.world_mut().query::<(&Choice, &BackgroundColor)>();
        for (Choice(row, index), color) in colors.iter(app.world()) {
            if *row == Row::Shadows {
                assert_eq!(color.0 == CHOSEN, *index == 0);
            }
        }
        // Même choix : rien de neuf à enregistrer.
        app.world_mut().resource_mut::<Menu>().unsaved = false;
        app.world_mut().trigger(Activate { entity });
        assert!(!app.world().resource::<Menu>().unsaved);
    }

    #[test]
    fn a_slider_moves_its_setting() {
        let mut app = app();
        escape(&mut app);
        let mut gauges = app.world_mut().query::<(Entity, &Gauge)>();
        let (source, _) = gauges
            .iter(app.world())
            .find(|(_, gauge)| gauge.0 == Row::SunAzimuth)
            .unwrap();
        app.world_mut().trigger(ValueChange {
            source,
            value: 181.0_f32,
            is_final: false,
        });
        app.update();
        assert_eq!(app.world().resource::<Graphics>().sun_azimuth, 180.0);
        let shown = app.world().entity(source).get::<SliderValue>();
        assert_eq!(shown, Some(&SliderValue(180.0)));
    }
}
