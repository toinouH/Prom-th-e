// SPDX-License-Identifier: MIT
//! Compile chaque `shaders/*.slang` en SPIR-V avec `slangc`, puis valide et
//! traduit le résultat avec naga vers toutes les cibles du client :
//! WGSL (WebGPU), HLSL (DX12), MSL (Metal), GLSL de bureau et GLSL ES (OpenGL).
//!
//! Si une seule cible échoue, le build échoue : un shader cassé sur un backend
//! est détecté ici, pas chez un joueur. Seuls le SPIR-V et le WGSL sont
//! embarqués dans le client ; les autres traductions restent dans `OUT_DIR`
//! pour inspection, car wgpu les refait lui-même à l'exécution.
//!
//! Les fichiers de `shaders/modules/` sont des modules importables
//! (`import ...;`) et ne sont pas compilés seuls.
//!
//! `slangc` est cherché dans cet ordre : variable `SLANGC`, puis
//! `$VULKAN_SDK/bin/slangc`, puis le `PATH`.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use naga::back::{glsl, hlsl, msl, wgsl};
use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use naga::{Module, ShaderStage};
use serde::Deserialize;

#[path = "build/bindings.rs"]
mod bindings;

type BuildResult<T> = Result<T, String>;

/// Versions GLSL visées : 3.30 core (OpenGL de bureau) et 3.00 ES (GLES / WebGL2).
const GLSL_VERSIONS: [(glsl::Version, &str); 2] = [
    (glsl::Version::Desktop(330), "glsl330"),
    (
        glsl::Version::Embedded {
            version: 300,
            is_webgl: false,
        },
        "glsl300es",
    ),
];

fn main() {
    if let Err(message) = run() {
        eprintln!("\nerreur client-shaders : {message}\n");
        std::process::exit(1);
    }
}

fn run() -> BuildResult<()> {
    let manifest_dir = PathBuf::from(env_var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env_var("OUT_DIR")?);
    let shader_dir = manifest_dir.join("shaders");

    println!("cargo::rerun-if-changed={}", shader_dir.display());
    println!("cargo::rerun-if-changed=SLANG_VERSION");
    println!("cargo::rerun-if-env-changed=SLANGC");
    println!("cargo::rerun-if-env-changed=VULKAN_SDK");

    let slangc = find_slangc();
    check_slang_version(&slangc, &manifest_dir)?;

    let sources = list_sources(&shader_dir)?;
    if sources.is_empty() {
        return Err(format!(
            "aucun fichier .slang dans {}",
            shader_dir.display()
        ));
    }

    let mut compiled = Vec::with_capacity(sources.len());
    for source in &sources {
        compiled.push(compile_shader(&slangc, &shader_dir, source, &out_dir)?);
    }

    write_registry(&out_dir, &compiled)
}

fn env_var(name: &str) -> BuildResult<String> {
    env::var(name).map_err(|error| format!("variable {name} absente : {error}"))
}

// ---------------------------------------------------------------------------
// slangc
// ---------------------------------------------------------------------------

fn executable(name: &str) -> String {
    // Le script de build tourne sur la machine hôte : c'est son OS qui compte.
    if env::consts::OS == "windows" {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

fn find_slangc() -> PathBuf {
    if let Some(path) = env::var_os("SLANGC") {
        return PathBuf::from(path);
    }
    if let Some(sdk) = env::var_os("VULKAN_SDK") {
        let candidate = Path::new(&sdk).join("bin").join(executable("slangc"));
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(executable("slangc"))
}

fn slangc_missing(slangc: &Path, error: &std::io::Error) -> String {
    format!(
        "impossible de lancer `{}` ({error}).\n\
         Installe Slang puis relance le build, au choix :\n\
         - le SDK Vulkan (il contient slangc) avec la variable VULKAN_SDK définie ;\n\
         - une release de https://github.com/shader-slang/slang/releases, avec slangc dans le PATH ;\n\
         - ou la variable SLANGC pointant vers l'exécutable.",
        slangc.display()
    )
}

/// Compare la version de `slangc` à celle figée dans `SLANG_VERSION`.
/// Un écart n'est qu'un avertissement : le build reste possible, mais les
/// sorties peuvent différer de celles testées.
fn check_slang_version(slangc: &Path, manifest_dir: &Path) -> BuildResult<()> {
    let pinned_path = manifest_dir.join("SLANG_VERSION");
    let pinned = fs::read_to_string(&pinned_path)
        .map_err(|error| format!("lecture de {} : {error}", pinned_path.display()))?;
    let pinned = pinned.trim();

    let output = Command::new(slangc)
        .arg("-version")
        .output()
        .map_err(|error| slangc_missing(slangc, &error))?;
    let reported = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let reported = reported.trim();

    if !reported.contains(pinned) {
        println!(
            "cargo::warning=slangc annonce « {reported} » alors que SLANG_VERSION fige {pinned} ; \
             les shaders peuvent différer de ceux testés"
        );
    }
    Ok(())
}

fn list_sources(shader_dir: &Path) -> BuildResult<Vec<PathBuf>> {
    let entries = fs::read_dir(shader_dir)
        .map_err(|error| format!("lecture de {} : {error}", shader_dir.display()))?;
    let mut sources = Vec::new();
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.is_file() && path.extension().is_some_and(|ext| ext == "slang") {
            sources.push(path);
        }
    }
    sources.sort();
    Ok(sources)
}

// ---------------------------------------------------------------------------
// Compilation d'un shader
// ---------------------------------------------------------------------------

struct CompiledShader {
    name: String,
    const_name: String,
    spirv_path: PathBuf,
    wgsl_path: PathBuf,
    entry_points: Vec<(String, ShaderStage)>,
    /// Module Rust de liaisons typées (voir `build/bindings.rs`).
    bindings: String,
}

#[derive(Deserialize)]
struct Reflection {
    #[serde(rename = "entryPoints", default)]
    entry_points: Vec<ReflectedEntryPoint>,
}

#[derive(Deserialize)]
struct ReflectedEntryPoint {
    name: String,
    stage: String,
}

fn shader_name(source: &Path) -> BuildResult<String> {
    let name = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| format!("nom de fichier invalide : {}", source.display()))?;
    let valid = !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if valid {
        Ok(name.to_owned())
    } else {
        Err(format!(
            "{} : un nom de shader doit être en snake_case ASCII (ex. `forward_opaque.slang`)",
            source.display()
        ))
    }
}

fn compile_shader(
    slangc: &Path,
    shader_dir: &Path,
    source: &Path,
    out_dir: &Path,
) -> BuildResult<CompiledShader> {
    let name = shader_name(source)?;
    let dir = out_dir.join(&name);
    fs::create_dir_all(&dir).map_err(|error| format!("création de {} : {error}", dir.display()))?;

    let spirv_path = dir.join(format!("{name}.spv"));
    let reflection_path = dir.join(format!("{name}.reflection.json"));

    // 1. Slang -> SPIR-V + réflexion.
    let output = Command::new(slangc)
        .arg(source)
        .args(["-target", "spirv", "-fvk-use-entrypoint-name"])
        .args(["-warnings-as-errors", "all"])
        .arg("-I")
        .arg(shader_dir.join("modules"))
        .arg("-o")
        .arg(&spirv_path)
        .arg("-reflection-json")
        .arg(&reflection_path)
        .output()
        .map_err(|error| slangc_missing(slangc, &error))?;
    if !output.status.success() {
        return Err(format!(
            "slangc a échoué sur {} :\n{}{}",
            source.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let reflection_text = fs::read_to_string(&reflection_path)
        .map_err(|error| format!("lecture de {} : {error}", reflection_path.display()))?;
    let reflection_json: serde_json::Value = serde_json::from_str(&reflection_text)
        .map_err(|error| format!("réflexion illisible pour {name} : {error}"))?;
    let reflection: Reflection = serde_json::from_value(reflection_json.clone())
        .map_err(|error| format!("réflexion illisible pour {name} : {error}"))?;
    let bindings = bindings::generate(&name, &reflection_json)?;
    let entry_points = reflection
        .entry_points
        .iter()
        .map(|entry| Ok((entry.name.clone(), parse_stage(&name, &entry.stage)?)))
        .collect::<BuildResult<Vec<_>>>()?;
    if entry_points.is_empty() {
        return Err(format!(
            "{name} : aucun point d'entrée [shader(...)] ; les modules sans point d'entrée vont dans shaders/modules/"
        ));
    }

    // 2. naga lit et valide le SPIR-V.
    let spirv = fs::read(&spirv_path)
        .map_err(|error| format!("lecture de {} : {error}", spirv_path.display()))?;
    // Mêmes options que wgpu quand il lit du SPIR-V : surtout pas de
    // retournement de l'axe Y, sinon le WGSL du navigateur serait à l'envers
    // par rapport au SPIR-V du bureau (vérifié par le test de rendu).
    let spv_options = naga::front::spv::Options {
        adjust_coordinate_space: false,
        strict_capabilities: true,
        block_ctx_dump_prefix: None,
    };
    let module = naga::front::spv::parse_u8_slice(&spirv, &spv_options)
        .map_err(|error| format!("naga ne sait pas lire le SPIR-V de {name} : {error}"))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::default())
        .validate(&module)
        .map_err(|error| format!("validation naga de {name} : {error:?}"))?;
    check_entry_points(&name, &module, &entry_points)?;

    // 3. Traduction vers chaque cible.
    let wgsl_path = dir.join(format!("{name}.wgsl"));
    let wgsl_source = wgsl::write_string(&module, &info, wgsl::WriterFlags::empty())
        .map_err(|error| format!("{name} -> WGSL : {error}"))?;
    write_file(&wgsl_path, &wgsl_source)?;

    write_file(
        &dir.join(format!("{name}.hlsl")),
        &to_hlsl(&name, &module, &info)?,
    )?;
    write_file(
        &dir.join(format!("{name}.metal")),
        &to_msl(&name, &module, &info)?,
    )?;

    for (entry, stage) in &entry_points {
        for (version, suffix) in GLSL_VERSIONS {
            let source = to_glsl(&name, &module, &info, entry, *stage, version)?;
            check_glsl_identifiers(&name, entry, suffix, &source)?;
            let extension = stage_extension(*stage);
            write_file(
                &dir.join(format!("{name}.{entry}.{extension}.{suffix}")),
                &source,
            )?;
        }
    }

    Ok(CompiledShader {
        const_name: name.to_uppercase(),
        name,
        spirv_path,
        wgsl_path,
        entry_points,
        bindings,
    })
}

fn parse_stage(shader: &str, stage: &str) -> BuildResult<ShaderStage> {
    match stage {
        "vertex" => Ok(ShaderStage::Vertex),
        "fragment" | "pixel" => Ok(ShaderStage::Fragment),
        "compute" => Ok(ShaderStage::Compute),
        other => Err(format!(
            "{shader} : étage « {other} » non pris en charge par le client"
        )),
    }
}

fn stage_extension(stage: ShaderStage) -> &'static str {
    match stage {
        ShaderStage::Vertex => "vert",
        ShaderStage::Fragment => "frag",
        ShaderStage::Compute => "comp",
        _ => "other",
    }
}

fn stage_variant(stage: ShaderStage) -> &'static str {
    match stage {
        ShaderStage::Vertex => "Vertex",
        ShaderStage::Fragment => "Fragment",
        _ => "Compute",
    }
}

/// Vérifie que naga voit exactement les points d'entrée annoncés par Slang.
fn check_entry_points(
    name: &str,
    module: &Module,
    entry_points: &[(String, ShaderStage)],
) -> BuildResult<()> {
    for (entry, stage) in entry_points {
        let found = module
            .entry_points
            .iter()
            .any(|ep| &ep.name == entry && ep.stage == *stage);
        if !found {
            return Err(format!(
                "{name} : le point d'entrée {entry} ({stage:?}) annoncé par Slang est absent du SPIR-V"
            ));
        }
    }
    Ok(())
}

fn to_hlsl(name: &str, module: &Module, info: &ModuleInfo) -> BuildResult<String> {
    let options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V5_1,
        ..Default::default()
    };
    let pipeline = hlsl::PipelineOptions::default();
    let mut source = String::new();
    hlsl::Writer::new(&mut source, &options, &pipeline)
        .write(module, info, None)
        .map_err(|error| format!("{name} -> HLSL (DX12) : {error}"))?;
    Ok(source)
}

fn to_msl(name: &str, module: &Module, info: &ModuleInfo) -> BuildResult<String> {
    let (source, _) = msl::write_string(
        module,
        info,
        &msl::Options::default(),
        &msl::PipelineOptions::default(),
    )
    .map_err(|error| format!("{name} -> MSL (Metal) : {error}"))?;
    Ok(source)
}

fn to_glsl(
    name: &str,
    module: &Module,
    info: &ModuleInfo,
    entry: &str,
    stage: ShaderStage,
    version: glsl::Version,
) -> BuildResult<String> {
    let options = glsl::Options {
        version,
        ..Default::default()
    };
    let pipeline = glsl::PipelineOptions {
        shader_stage: stage,
        entry_point: entry.to_owned(),
        multiview: None,
    };
    let mut source = String::new();
    let mut writer = glsl::Writer::new(
        &mut source,
        module,
        info,
        &options,
        &pipeline,
        naga::proc::BoundsCheckPolicies::default(),
    )
    .map_err(|error| format!("{name}::{entry} -> GLSL {version:?} : {error}"))?;
    writer
        .write()
        .map_err(|error| format!("{name}::{entry} -> GLSL {version:?} : {error}"))?;
    drop(writer);
    Ok(source)
}

/// La spécification GLSL réserve les identifiants contenant `__`, et les
/// pilotes stricts (Intel notamment) les refusent. On le vérifie ici plutôt
/// que de le découvrir sur un HD 4400.
fn check_glsl_identifiers(name: &str, entry: &str, suffix: &str, source: &str) -> BuildResult<()> {
    let offending = source
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|word| word.contains("__"));
    match offending {
        Some(word) => Err(format!(
            "{name}::{entry} ({suffix}) : identifiant réservé « {word} » dans le GLSL généré ; \
             les pilotes OpenGL stricts le refuseront"
        )),
        None => Ok(()),
    }
}

fn write_file(path: &Path, contents: &str) -> BuildResult<()> {
    fs::write(path, contents).map_err(|error| format!("écriture de {} : {error}", path.display()))
}

// ---------------------------------------------------------------------------
// Registre Rust généré
// ---------------------------------------------------------------------------

fn write_registry(out_dir: &Path, shaders: &[CompiledShader]) -> BuildResult<()> {
    let mut code = String::from("// Généré par build.rs : ne pas modifier.\n\n");
    for shader in shaders {
        let spirv = shader.spirv_path.display().to_string();
        let wgsl = shader.wgsl_path.display().to_string();
        let _ = writeln!(code, "/// Shader `{0}` (`shaders/{0}.slang`).", shader.name);
        let _ = writeln!(
            code,
            "pub static {}: CompiledShader = CompiledShader {{",
            shader.const_name
        );
        let _ = writeln!(code, "    name: {:?},", shader.name);
        let _ = writeln!(code, "    spirv: include_bytes!({spirv:?}),");
        let _ = writeln!(code, "    wgsl: include_str!({wgsl:?}),");
        let _ = writeln!(code, "    entry_points: &[");
        for (entry, stage) in &shader.entry_points {
            let _ = writeln!(
                code,
                "        EntryPoint {{ name: {entry:?}, stage: Stage::{} }},",
                stage_variant(*stage)
            );
        }
        let _ = writeln!(code, "    ],");
        let _ = writeln!(code, "}};\n");
        code.push_str(&shader.bindings);
    }

    let _ = writeln!(
        code,
        "/// Tous les shaders du client, dans l'ordre alphabétique."
    );
    let _ = write!(code, "pub static ALL: &[&CompiledShader] = &[");
    for shader in shaders {
        let _ = write!(code, "&{}, ", shader.const_name);
    }
    let _ = writeln!(code, "];");

    write_file(&out_dir.join("shaders.rs"), &code)
}
