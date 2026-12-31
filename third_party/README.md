# Copies modifiées

## wgpu-hal 30.0.2

La couche basse de [wgpu](https://github.com/gfx-rs/wgpu) (MIT ou Apache 2.0, licences dans le dossier), sans ses exemples. Seuls `src/gles/wgl.rs` et une ligne de `src/gles/mod.rs` changent.

Sous Windows, wgpu prend et rend le contexte OpenGL autour de chaque appel : 76 changements par image, environ 2 ms. Un fil peut maintenant le garder (`gles::keep_current`) ; il ne le rend que si un autre fil l'attend. Mesuré sur RTX 4060 Ti, carte d'entraînement, synchro à 240 Hz : 157 images/s avant, 236 après.

À retirer si wgpu le fait un jour lui-même ; à refaire à chaque montée de version de wgpu.
