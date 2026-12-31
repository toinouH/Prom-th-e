# Copies modifiées

## wgpu-hal 30.0.2

La couche basse de [wgpu](https://github.com/gfx-rs/wgpu) (MIT ou Apache 2.0, licences dans le dossier), sans ses exemples. Dans `src/gles` : `sticky.rs` est ajouté, `wgl.rs` (Windows), `egl.rs` (Linux) et `mod.rs` s'en servent ; `device.rs` change d'une ligne. Le reste est intact.

wgpu prend et rend le contexte OpenGL autour de chaque appel : 76 changements par image, environ 2 ms sous Windows. Un fil peut maintenant le garder (`gles::keep_current`) ; il ne le rend que si un autre fil l'attend. Mesuré sur RTX 4060 Ti, carte d'entraînement, synchro à 240 Hz : 157 images/s avant, 236 après.

Autre changement, dans `mod.rs` et `device.rs` : les lectures de texture (`texelFetch`) ne sont vérifiées que si le module de shader le demande, comme sur les autres cartes graphiques. wgpu les vérifiait toujours en OpenGL, même pour un module créé sans vérifications (`create_shader_module_trusted`), et l'éclairage en fait des dizaines par pixel. Mesuré au même endroit, en 1920 × 1080 : de 107–200 à 122–241 images/s.

À retirer si wgpu le fait un jour lui-même ; à refaire à chaque montée de version de wgpu.
