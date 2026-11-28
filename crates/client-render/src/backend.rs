// SPDX-License-Identifier: MIT
//! Choix du backend graphique.
//!
//! Défauts par plateforme : DX12 sous Windows, Vulkan sous Linux, Metal sous
//! macOS, avec OpenGL en secours sous Windows et Linux pour les vieux GPU
//! (ex. Intel HD 4400 : ni DX12 ni Vulkan sous Windows). Le joueur peut
//! forcer un backend avec `--backend` ou la variable `WGPU_BACKEND`.

use std::fmt;
use std::str::FromStr;

use bevy::render::settings::Backends;

/// Backend demandé explicitement par le joueur.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GraphicsBackend {
    Dx12,
    Vulkan,
    Metal,
    OpenGl,
    WebGpu,
}

impl GraphicsBackend {
    pub const ALL: [Self; 5] = [
        Self::Dx12,
        Self::Vulkan,
        Self::Metal,
        Self::OpenGl,
        Self::WebGpu,
    ];

    /// Les backends wgpu correspondants.
    pub fn backends(self) -> Backends {
        match self {
            Self::Dx12 => Backends::DX12,
            Self::Vulkan => Backends::VULKAN,
            Self::Metal => Backends::METAL,
            Self::OpenGl => Backends::GL,
            Self::WebGpu => Backends::BROWSER_WEBGPU,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Dx12 => "dx12",
            Self::Vulkan => "vulkan",
            Self::Metal => "metal",
            Self::OpenGl => "gl",
            Self::WebGpu => "webgpu",
        }
    }
}

impl fmt::Display for GraphicsBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Nom de backend inconnu.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("backend « {0} » inconnu (choix : dx12, vulkan, metal, gl, webgpu)")]
pub struct UnknownBackend(pub String);

impl FromStr for GraphicsBackend {
    type Err = UnknownBackend;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "dx12" | "d3d12" | "directx12" => Ok(Self::Dx12),
            "vulkan" | "vk" => Ok(Self::Vulkan),
            "metal" | "mtl" => Ok(Self::Metal),
            "gl" | "opengl" | "gles" => Ok(Self::OpenGl),
            "webgpu" => Ok(Self::WebGpu),
            _ => Err(UnknownBackend(text.to_owned())),
        }
    }
}

/// Backends essayés quand le joueur n'a rien demandé.
/// Le premier est le défaut de la plateforme, le second le secours.
pub fn platform_default() -> Backends {
    if cfg!(target_arch = "wasm32") {
        Backends::BROWSER_WEBGPU
    } else if cfg!(target_os = "windows") {
        Backends::DX12 | Backends::GL
    } else if cfg!(any(target_os = "macos", target_os = "ios")) {
        Backends::METAL
    } else {
        Backends::VULKAN | Backends::GL
    }
}

/// Lit `--backend <nom>` ou `--backend=<nom>` dans les arguments.
pub fn from_args<I, S>(args: I) -> Result<Option<GraphicsBackend>, UnknownBackend>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let arg = arg.as_ref();
        if let Some(value) = arg.strip_prefix("--backend=") {
            return value.parse().map(Some);
        }
        if arg == "--backend" {
            return match args.next() {
                Some(value) => value.as_ref().parse().map(Some),
                None => Err(UnknownBackend(String::new())),
            };
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for backend in GraphicsBackend::ALL {
            assert_eq!(backend.name().parse(), Ok(backend));
        }
        assert_eq!("OpenGL".parse(), Ok(GraphicsBackend::OpenGl));
        assert!("dx11".parse::<GraphicsBackend>().is_err());
    }

    #[test]
    fn reads_the_backend_argument() {
        assert_eq!(
            from_args(["promethee", "--backend", "gl"]),
            Ok(Some(GraphicsBackend::OpenGl))
        );
        assert_eq!(
            from_args(["promethee", "--backend=dx12"]),
            Ok(Some(GraphicsBackend::Dx12))
        );
        assert_eq!(from_args(["promethee"]), Ok(None));
        assert!(from_args(["promethee", "--backend"]).is_err());
    }

    #[test]
    fn desktop_defaults_keep_an_opengl_fallback() {
        if cfg!(any(target_os = "windows", target_os = "linux")) {
            assert!(platform_default().contains(Backends::GL));
        }
    }
}
