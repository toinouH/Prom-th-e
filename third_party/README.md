# Copies modifiées

## wgpu-hal 30.0.2

La couche basse de [wgpu](https://github.com/gfx-rs/wgpu) (MIT ou Apache 2.0, licences dans le dossier), sans ses exemples. Dans `src/gles` : `sticky.rs` est ajouté, `wgl.rs` (Windows), `egl.rs` (Linux) et `mod.rs` s'en servent ; `device.rs` change d'une ligne. Le reste est intact.

wgpu prend et rend le contexte OpenGL autour de chaque appel : 76 changements par image, environ 2 ms sous Windows. Un fil peut maintenant le garder (`gles::keep_current`) ; il ne le rend que si un autre fil l'attend. Mesuré sur RTX 4060 Ti, carte d'entraînement, synchro à 240 Hz : 157 images/s avant, 236 après.

Autre changement, dans `mod.rs` et `device.rs` : les lectures de texture (`texelFetch`) ne sont vérifiées que si le module de shader le demande, comme sur les autres cartes graphiques. wgpu les vérifiait toujours en OpenGL, même pour un module créé sans vérifications (`create_shader_module_trusted`), et l'éclairage en fait des dizaines par pixel. Mesuré au même endroit, en 1920 × 1080 : de 107–200 à 122–241 images/s.

À retirer si wgpu le fait un jour lui-même ; à refaire à chaque montée de version de wgpu.

## bevy_winit 0.20.1

La fenêtre et les entrées de [Bevy](https://github.com/bevyengine/bevy) (MIT ou Apache 2.0, licences dans le dossier). Seul `src/state.rs` change, aux endroits marqués « Prométhée » : un simple mouvement de souris est noté pour l'image suivante, sans refaire à chaque fois la liste des écrans ni l'état des fenêtres.

## winit 0.30.13

La brique sous la précédente, [winit](https://github.com/rust-windowing/winit) (Apache 2.0, licence dans le dossier), sans ses exemples ni ses essais. Dans `src/platform_impl/windows`, `event_loop.rs` et `raw_input.rs` changent, aux endroits marqués « Prométhée » :

- tous les mouvements en attente sont lus d'un coup, au lieu d'un message chacun ;
- le dessin et les échéances ont leur tour au moins toutes les millisecondes. Windows ne demande de dessiner que lorsqu'il n'y a plus d'autre message : une souris à 8000 Hz l'en empêchait.

Mesuré à environ 4000 mouvements par seconde, OpenGL, 1920 × 1080 : 1 image/s avant et 120 après avec une limite à 120 ; 87 avant et 225 après sans limite ni synchro.

À refaire à chaque montée de version de Bevy, ou à retirer s'ils le font eux-mêmes.
