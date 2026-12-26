// SPDX-License-Identifier: MIT
//! Liaisons Rust typées, générées depuis la réflexion JSON de Slang.
//!
//! Pour chaque shader, on produit un module `<shader>` avec :
//! - un sous-module par paramètre lié (`GROUP`, `BINDING`) ;
//! - une struct par type de constant buffer, avec `SIZE` et `to_bytes()` qui
//!   place chaque champ à l'offset calculé par Slang.
//!
//! Si un shader change la forme d'un buffer, le code Rust qui l'utilise ne
//! compile plus : l'erreur arrive au build, pas sur le GPU d'un joueur.

use std::collections::HashSet;
use std::fmt::Write as _;

use serde_json::Value;

type GenResult<T> = Result<T, String>;

/// Code Rust du module de liaisons d'un shader.
pub fn generate(shader: &str, reflection: &Value) -> GenResult<String> {
    let mut code = String::new();
    let mut structs = HashSet::new();
    let _ = writeln!(
        code,
        "/// Liaisons typées de `shaders/{shader}.slang`, générées depuis la réflexion Slang."
    );
    let _ = writeln!(code, "pub mod {shader} {{");
    let parameters = reflection
        .get("parameters")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for parameter in parameters {
        write_parameter(&mut code, &mut structs, shader, parameter)?;
    }
    let _ = writeln!(code, "}}\n");
    Ok(code)
}

fn write_parameter(
    code: &mut String,
    structs: &mut HashSet<String>,
    shader: &str,
    parameter: &Value,
) -> GenResult<()> {
    let name = str_field(parameter, "name", shader)?;
    let binding = &parameter["binding"];
    match binding["kind"].as_str() {
        Some("descriptorTableSlot") => {}
        other => {
            return Err(format!(
                "{shader} : paramètre `{name}` lié en {other:?}, non pris en charge par le générateur \
                 de liaisons (seuls les descripteurs le sont pour l'instant)"
            ));
        }
    }
    let index = binding["index"]
        .as_u64()
        .ok_or_else(|| format!("{shader} : `{name}` sans index de liaison"))?;
    let space = binding.get("space").and_then(Value::as_u64).unwrap_or(0);
    let module = rust_ident(&snake_case(name));

    let _ = writeln!(
        code,
        "    /// Paramètre `{name}` : groupe {space}, liaison {index}."
    );
    let _ = writeln!(code, "    pub mod {module} {{");
    let _ = writeln!(code, "        pub const GROUP: u32 = {space};");
    let _ = writeln!(code, "        pub const BINDING: u32 = {index};");
    let _ = writeln!(code, "    }}");

    if parameter["type"]["kind"].as_str() == Some("constantBuffer") {
        write_struct(
            code,
            structs,
            shader,
            name,
            &parameter["type"]["elementVarLayout"],
        )?;
    }
    Ok(())
}

/// Un champ scalaire, vectoriel ou tableau de vecteurs d'un constant
/// buffer.
struct Field {
    name: String,
    rust_type: String,
    /// Composantes par élément.
    count: u64,
    offset: u64,
    stride: u64,
    /// Tableau : nombre d'éléments et pas entre deux éléments, en octets.
    array: Option<(u64, u64)>,
}

fn write_struct(
    code: &mut String,
    structs: &mut HashSet<String>,
    shader: &str,
    parameter: &str,
    layout: &Value,
) -> GenResult<()> {
    let ty = &layout["type"];
    if ty["kind"].as_str() != Some("struct") {
        return Err(format!(
            "{shader} : le constant buffer `{parameter}` doit contenir une struct"
        ));
    }
    let struct_name = str_field(ty, "name", shader)?;
    if !structs.insert(struct_name.to_owned()) {
        return Ok(());
    }
    let size = layout["binding"]["size"]
        .as_u64()
        .ok_or_else(|| format!("{shader} : taille inconnue pour `{struct_name}`"))?;

    let mut fields = Vec::new();
    for field in ty["fields"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        fields.push(parse_field(shader, struct_name, field)?);
    }

    let _ = writeln!(
        code,
        "\n    /// `{struct_name}` ({size} octets, offsets calculés par Slang)."
    );
    // `Default` n'est pas dérivable pour les tableaux de plus de 32
    // éléments : écrit à la main dans ce cas.
    let has_array = fields
        .iter()
        .any(|f| f.array.is_some_and(|(elements, _)| elements > 32));
    let _ = writeln!(
        code,
        "    #[derive(Clone, Copy, Debug, {}PartialEq)]",
        if has_array { "" } else { "Default, " }
    );
    let _ = writeln!(code, "    pub struct {struct_name} {{");
    for field in &fields {
        let _ = writeln!(code, "        pub {}: {},", field.name, field.rust_type);
    }
    let _ = writeln!(code, "    }}\n");
    if has_array {
        let _ = writeln!(code, "    impl Default for {struct_name} {{");
        let _ = writeln!(code, "        fn default() -> Self {{");
        let _ = writeln!(code, "            Self {{");
        for field in &fields {
            let value = match field.array {
                Some((elements, _)) => format!("[Default::default(); {elements}]"),
                None => "Default::default()".to_owned(),
            };
            let _ = writeln!(code, "                {}: {value},", field.name);
        }
        let _ = writeln!(code, "            }}");
        let _ = writeln!(code, "        }}");
        let _ = writeln!(code, "    }}\n");
    }
    let _ = writeln!(code, "    impl {struct_name} {{");
    let _ = writeln!(code, "        /// Taille du buffer GPU, en octets.");
    let _ = writeln!(code, "        pub const SIZE: usize = {size};\n");
    let _ = writeln!(
        code,
        "        /// Octets à copier dans le buffer GPU (petit-boutiste)."
    );
    let _ = writeln!(
        code,
        "        pub fn to_bytes(&self) -> [u8; Self::SIZE] {{"
    );
    let _ = writeln!(code, "            let mut bytes = [0u8; Self::SIZE];");
    for field in &fields {
        if let Some((elements, element_stride)) = field.array {
            // Tableau : une boucle plutôt qu'une ligne par composante.
            let last = field.offset
                + (elements - 1) * element_stride
                + (field.count - 1) * field.stride
                + 4;
            if last > size {
                return Err(format!(
                    "{shader} : `{struct_name}.{}` dépasse la taille du buffer",
                    field.name
                ));
            }
            let _ = writeln!(
                code,
                "            for (i, element) in self.{}.iter().enumerate() {{",
                field.name
            );
            let _ = writeln!(
                code,
                "                for (c, value) in element.iter().enumerate() {{"
            );
            // Pas de « 0 + » dans le code généré (clippy).
            let base = match field.offset {
                0 => String::new(),
                offset => format!("{offset} + "),
            };
            let _ = writeln!(
                code,
                "                    let start = {base}i * {element_stride} + c * {};",
                field.stride
            );
            let _ = writeln!(
                code,
                "                    bytes[start..start + 4].copy_from_slice(&value.to_le_bytes());"
            );
            let _ = writeln!(code, "                }}");
            let _ = writeln!(code, "            }}");
            continue;
        }
        for component in 0..field.count {
            let start = field.offset + component * field.stride;
            let end = start + 4;
            if end > size {
                return Err(format!(
                    "{shader} : `{struct_name}.{}` dépasse la taille du buffer",
                    field.name
                ));
            }
            let access = if field.count == 1 {
                format!("self.{}", field.name)
            } else {
                format!("self.{}[{component}]", field.name)
            };
            let _ = writeln!(
                code,
                "            bytes[{start}..{end}].copy_from_slice(&{access}.to_le_bytes());"
            );
        }
    }
    let _ = writeln!(code, "            bytes");
    let _ = writeln!(code, "        }}");
    let _ = writeln!(code, "    }}");
    Ok(())
}

fn parse_field(shader: &str, struct_name: &str, field: &Value) -> GenResult<Field> {
    let name = str_field(field, "name", shader)?;
    let offset = field["binding"]["offset"]
        .as_u64()
        .ok_or_else(|| format!("{shader} : offset inconnu pour `{struct_name}.{name}`"))?;
    let ty = &field["type"];
    let unsupported = || {
        format!(
            "{shader} : type de `{struct_name}.{name}` non pris en charge par le générateur \
             (scalaires et vecteurs 32 bits seulement pour l'instant)"
        )
    };
    // Tableau de vecteurs : on décrit l'élément, et on garde le nombre
    // d'éléments et leur pas.
    let (ty, array) = match ty["kind"].as_str() {
        Some("array") => {
            let elements = ty["elementCount"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(unsupported)?;
            let stride = ty["uniformStride"].as_u64().ok_or_else(unsupported)?;
            (&ty["elementType"], Some((elements, stride)))
        }
        _ => (ty, None),
    };
    let (scalar_type, count, stride) = match ty["kind"].as_str() {
        Some("scalar") if array.is_none() => (ty["scalarType"].as_str(), 1, 4),
        Some("vector") => {
            let count = ty["elementCount"].as_u64().ok_or_else(unsupported)?;
            let stride = if array.is_some() {
                4
            } else {
                field["binding"]["elementStride"].as_u64().unwrap_or(4)
            };
            (ty["elementType"]["scalarType"].as_str(), count, stride)
        }
        _ => return Err(unsupported()),
    };
    let scalar = match scalar_type {
        Some("float32") => "f32",
        Some("int32") => "i32",
        Some("uint32") => "u32",
        _ => return Err(unsupported()),
    };
    if !(1..=4).contains(&count) || stride < 4 {
        return Err(unsupported());
    }
    let element = if count == 1 {
        scalar.to_owned()
    } else {
        format!("[{scalar}; {count}]")
    };
    let rust_type = match array {
        Some((elements, _)) => format!("[{element}; {elements}]"),
        None => element,
    };
    Ok(Field {
        name: rust_ident(&snake_case(name)),
        rust_type,
        count,
        offset,
        stride,
        array,
    })
}

fn str_field<'a>(value: &'a Value, key: &str, shader: &str) -> GenResult<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("{shader} : réflexion sans champ `{key}`"))
}

/// `tintColor` -> `tint_color`, `HDRScale` -> `hdr_scale`.
pub fn snake_case(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    for (index, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let previous = index.checked_sub(1).map(|i| chars[i]);
            let next = chars.get(index + 1).copied();
            let boundary = previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
                || (previous.is_some_and(|p| p.is_ascii_uppercase())
                    && next.is_some_and(|n| n.is_ascii_lowercase()));
            if boundary && !out.ends_with('_') {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Préfixe `r#` les mots-clés Rust.
fn rust_ident(name: &str) -> String {
    const KEYWORDS: &[&str] = &[
        "as", "async", "await", "box", "break", "const", "continue", "crate", "dyn", "else",
        "enum", "extern", "false", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "match",
        "mod", "move", "mut", "pub", "ref", "return", "static", "struct", "trait", "true", "type",
        "unsafe", "use", "where", "while", "yield",
    ];
    if KEYWORDS.contains(&name) {
        format!("r#{name}")
    } else {
        name.to_owned()
    }
}
