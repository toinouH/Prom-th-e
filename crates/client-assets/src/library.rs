// SPDX-License-Identifier: MIT
//! Contenu installé par le joueur dans `resources/`.
//!
//! ```text
//! resources/
//!   heroes/<nom>/manifest.json + fichiers
//!   maps/<nom>/manifest.json + fichiers
//! ```
//!
//! Chaque paquet est validé (manifeste, chemins, tailles, empreintes) avant
//! d'être accepté. Un paquet invalide est écarté et signalé ; il n'empêche
//! jamais le jeu de démarrer.

use std::path::{Path, PathBuf};

use crate::Manifest;

/// Nom du manifeste dans un paquet.
pub const MANIFEST_FILE: &str = "manifest.json";

/// Catégorie de contenu, c'est-à-dire sous-dossier de `resources/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Hero,
    Map,
}

impl Category {
    pub const ALL: [Self; 2] = [Self::Hero, Self::Map];

    pub fn directory(self) -> &'static str {
        match self {
            Self::Hero => "heroes",
            Self::Map => "maps",
        }
    }
}

/// Un paquet validé.
#[derive(Clone, Debug)]
pub struct InstalledPackage {
    pub category: Category,
    /// Nom du dossier du paquet.
    pub name: String,
    pub dir: PathBuf,
    pub manifest: Manifest,
}

impl InstalledPackage {
    /// Chemin d'un fichier du paquet (déjà validé par le manifeste).
    pub fn file(&self, path: &str) -> PathBuf {
        self.dir.join(path)
    }
}

/// Résultat du scan de `resources/`.
#[derive(Clone, Debug, Default)]
pub struct Library {
    pub packages: Vec<InstalledPackage>,
    /// Paquets écartés et raisons, pour le journal.
    pub problems: Vec<String>,
}

impl Library {
    pub fn of(&self, category: Category) -> impl Iterator<Item = &InstalledPackage> {
        self.packages.iter().filter(move |p| p.category == category)
    }
}

/// Parcourt `root` et valide chaque paquet trouvé.
pub fn scan(root: &Path) -> Library {
    let mut library = Library::default();
    if !root.is_dir() {
        library
            .problems
            .push(format!("dossier de contenu absent : {}", root.display()));
        return library;
    }
    for category in Category::ALL {
        let dir = root.join(category.directory());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        dirs.sort();
        for package_dir in dirs {
            match load_package(category, &package_dir) {
                Ok(package) => library.packages.push(package),
                Err(reason) => library
                    .problems
                    .push(format!("{} écarté : {reason}", package_dir.display())),
            }
        }
    }
    library
}

fn load_package(category: Category, dir: &Path) -> Result<InstalledPackage, String> {
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("nom de dossier illisible")?
        .to_owned();
    let manifest_path = dir.join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|error| format!("{MANIFEST_FILE} illisible ({error})"))?;
    let manifest = Manifest::from_json(&text).map_err(|error| error.to_string())?;

    let expected = format!("{}/{name}", category.directory());
    if manifest.name != expected {
        return Err(format!(
            "le manifeste s'appelle « {} », attendu « {expected} »",
            manifest.name
        ));
    }
    for entry in manifest.client_entries() {
        let bytes = std::fs::read(dir.join(&entry.path))
            .map_err(|error| format!("« {} » illisible ({error})", entry.path))?;
        entry.verify(&bytes).map_err(|error| error.to_string())?;
    }
    Ok(InstalledPackage {
        category,
        name,
        dir: dir.to_owned(),
        manifest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AssetKind, ContentHash, Entry, FORMAT_VERSION, Origin, Side};

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("promethee-lib-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_package(
        root: &Path,
        category: Category,
        name: &str,
        manifest_name: &str,
        data: &[u8],
    ) {
        let dir = root.join(category.directory()).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.glb"), data).unwrap();
        let manifest = Manifest {
            format_version: FORMAT_VERSION,
            name: manifest_name.to_owned(),
            origin: Origin::default(),
            entries: vec![Entry {
                path: "model.glb".to_owned(),
                kind: AssetKind::Gltf,
                side: Side::Client,
                size: 5,
                sha256: ContentHash::of(b"hello"),
            }],
        };
        std::fs::write(
            dir.join(MANIFEST_FILE),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn valid_packages_are_listed_and_broken_ones_reported() {
        let root = temp_root("scan");
        write_package(&root, Category::Hero, "ok", "heroes/ok", b"hello");
        write_package(&root, Category::Hero, "corrupt", "heroes/corrupt", b"jello");
        write_package(&root, Category::Map, "misnamed", "maps/other", b"hello");
        std::fs::create_dir_all(root.join("maps").join("empty")).unwrap();

        let library = scan(&root);
        let names: Vec<_> = library.packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["ok"]);
        assert_eq!(library.of(Category::Hero).count(), 1);
        assert_eq!(library.of(Category::Map).count(), 0);
        assert_eq!(library.problems.len(), 3, "{:?}", library.problems);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_root_is_reported_not_fatal() {
        let library = scan(Path::new("/chemin/qui/n/existe/pas"));
        assert!(library.packages.is_empty());
        assert_eq!(library.problems.len(), 1);
    }
}
