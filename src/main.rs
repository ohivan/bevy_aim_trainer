mod player_camera;
mod static_clicking;

use std::num::NonZero;

use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, MonitorSelection, PresentMode, WindowMode};

use player_camera::PlayerCameraPlugin;
use static_clicking::StaticClickingPlugin;

const ARENA_WIDTH: f32 = 24.0;
const ARENA_DEPTH: f32 = 24.0;
const WALL_HEIGHT: f32 = 8.0;
const WALL_THICKNESS: f32 = 0.5;

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins.set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Bevy Aim Trainer".into(),
                    present_mode: PresentMode::AutoNoVsync,
                    desired_maximum_frame_latency: NonZero::new(1),
                    mode: WindowMode::BorderlessFullscreen(MonitorSelection::Current),
                    ..default()
                }),
                primary_cursor_options: Some(CursorOptions {
                    grab_mode: CursorGrabMode::Locked,
                    visible: false,
                    ..default()
                }),
                ..default()
            }),
            PlayerCameraPlugin,
            StaticClickingPlugin,
        ))
        .add_systems(Startup, setup_scene)
        .run();
}

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let floor_material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.28, 0.30, 0.33),
        perceptual_roughness: 0.9,
        ..default()
    });
    let wall_material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.55, 0.58, 0.62),
        perceptual_roughness: 0.85,
        ..default()
    });
    let front_wall_material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.45, 0.52, 0.60),
        perceptual_roughness: 0.85,
        ..default()
    });

    // Plane floor
    commands.spawn((
        Name::new("Floor"),
        Mesh3d(meshes.add(Plane3d::default().mesh().size(ARENA_WIDTH, ARENA_DEPTH))),
        MeshMaterial3d(floor_material),
        Transform::IDENTITY,
    ));

    // Four enclosing walls (flush corners, no overlapping faces)
    let half_w = ARENA_WIDTH * 0.5;
    let half_d = ARENA_DEPTH * 0.5;
    let half_h = WALL_HEIGHT * 0.5;
    let half_t = WALL_THICKNESS * 0.5;

    let ns_wall_mesh = meshes.add(Cuboid::new(
        ARENA_WIDTH + WALL_THICKNESS * 2.0,
        WALL_HEIGHT,
        WALL_THICKNESS,
    ));
    let ew_wall_mesh = meshes.add(Cuboid::new(WALL_THICKNESS, WALL_HEIGHT, ARENA_DEPTH));

    // North (front, -Z)
    commands.spawn((
        Name::new("Wall North"),
        Mesh3d(ns_wall_mesh.clone()),
        MeshMaterial3d(front_wall_material),
        Transform::from_xyz(0.0, half_h, -(half_d + half_t)),
    ));

    // South (back, +Z)
    commands.spawn((
        Name::new("Wall South"),
        Mesh3d(ns_wall_mesh),
        MeshMaterial3d(wall_material.clone()),
        Transform::from_xyz(0.0, half_h, half_d + half_t),
    ));

    // West (left, -X)
    commands.spawn((
        Name::new("Wall West"),
        Mesh3d(ew_wall_mesh.clone()),
        MeshMaterial3d(wall_material.clone()),
        Transform::from_xyz(-(half_w + half_t), half_h, 0.0),
    ));

    // East (right, +X)
    commands.spawn((
        Name::new("Wall East"),
        Mesh3d(ew_wall_mesh),
        MeshMaterial3d(wall_material),
        Transform::from_xyz(half_w + half_t, half_h, 0.0),
    ));

    // Directional light
    commands.spawn((
        Name::new("Directional Light"),
        DirectionalLight {
            illuminance: light_consts::lux::AMBIENT_DAYLIGHT,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(6.0, 12.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}
