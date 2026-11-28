// SPDX-License-Identifier: MIT
//! Outils partagés par les tests de rendu.
#![allow(dead_code)]

/// Taille des images de test, en pixels.
pub const SIZE: u32 = 64;

/// Les tests GPU échouent au lieu d'être ignorés si `PROMETHEE_GPU_TESTS=1`.
pub fn require_gpu() -> bool {
    std::env::var("PROMETHEE_GPU_TESTS").is_ok_and(|value| value == "1")
}

/// Un adaptateur graphique est-il disponible pour `WGPU_BACKEND` ?
pub fn adapter_available() -> bool {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::from_env().unwrap_or_default();
    let instance = wgpu::Instance::new(descriptor);
    pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).is_ok()
}

/// Si `PROMETHEE_RENDER_DUMP=<dossier>` est défini, enregistre l'image en PPM
/// (lisible par la plupart des visionneuses) pour la regarder à l'œil.
pub fn dump_ppm(pixels: &[[u8; 4]], name: &str) {
    let Some(dir) = std::env::var_os("PROMETHEE_RENDER_DUMP") else {
        return;
    };
    let mut data = format!("P6\n{SIZE} {SIZE}\n255\n").into_bytes();
    for rgba in pixels {
        data.extend_from_slice(&rgba[..3]);
    }
    let path = std::path::Path::new(&dir).join(format!("{name}.ppm"));
    std::fs::write(&path, data).expect("écriture de l'image");
    eprintln!("image enregistrée : {}", path.display());
}

pub fn pixel(pixels: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
    pixels[(y * SIZE + x) as usize]
}

pub fn is_black(rgba: [u8; 4]) -> bool {
    rgba[..3].iter().all(|&c| c < 8)
}

/// Indice du canal dominant (0 rouge, 1 vert, 2 bleu).
pub fn dominant(rgba: [u8; 4]) -> usize {
    (0..3).max_by_key(|&i| rgba[i]).unwrap_or(0)
}

/// Vérifie le triangle de démonstration : sommets rouge (haut), vert
/// (bas-gauche) et bleu (bas-droite), pointe en haut, fond noir.
///
/// En espace clip, les sommets sont (0, 0.5), (-0.5, -0.5) et (0.5, -0.5),
/// soit en pixels (32, 16), (16, 48) et (48, 48).
pub fn assert_upright_triangle(pixels: &[[u8; 4]], context: &str) {
    let top = pixel(pixels, 32, 20);
    let bottom_left = pixel(pixels, 20, 45);
    let bottom_right = pixel(pixels, 44, 45);
    assert_eq!(dominant(top), 0, "{context} : haut {top:?} pas rouge");
    assert_eq!(
        dominant(bottom_left),
        1,
        "{context} : bas-gauche {bottom_left:?} pas vert"
    );
    assert_eq!(
        dominant(bottom_right),
        2,
        "{context} : bas-droite {bottom_right:?} pas bleu"
    );

    // Pointe en haut : le coin haut-gauche est vide. Un triangle à l'envers
    // aurait sa base en haut et couvrirait ce pixel.
    let upper_corner = pixel(pixels, 20, 20);
    assert!(
        is_black(upper_corner),
        "{context} : triangle à l'envers ({upper_corner:?})"
    );
    assert!(
        is_black(pixel(pixels, 32, 56)),
        "{context} : pixel sous le triangle non vide"
    );
    assert!(is_black(pixel(pixels, 2, 2)), "{context} : fond non vide");
}
