//! The sound packs on this Mac: those inside the app and those the user imported.

use crate::mechvibes;
use crate::pack::Pack;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Stable name used in the settings: the file name without its extension.
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub imported: bool,
}

/// Inside the app bundle, or the project's own folder when run without one.
fn built_in() -> PathBuf {
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).unwrap_or_default();
    let bundled = exe.parent().unwrap_or(Path::new("")).join("../Resources/Packs");
    if bundled.is_dir() { bundled } else { Path::new(env!("CARGO_MANIFEST_DIR")).join("packs") }
}

pub fn imported_folder() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/Application Support/Soft Keys/Packs")
}

fn list_folder(folder: &Path, imported: bool) -> Vec<Entry> {
    let mut found: Vec<Entry> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension()? != "ktpack" {
                return None;
            }
            Some(Entry { id: path.file_stem()?.to_str()?.into(), name: Pack::name_of(&path)?, path, imported })
        })
        .collect();
    found.sort_by_key(|e| e.name.to_lowercase());
    found
}

/// Built-in packs first, each group by name.
pub fn list() -> Vec<Entry> {
    let mut all = list_folder(&built_in(), false);
    all.extend(list_folder(&imported_folder(), true));
    all
}

/// Converts a Mechvibes pack folder and adds it to the library. Importing the same pack again
/// replaces it. Returns its id.
pub fn import(folder: &Path) -> Result<String, String> {
    save(mechvibes::convert(folder)?, &imported_folder())
}

fn save(pack: mechvibes::Imported, to: &Path) -> Result<String, String> {
    // Check the result with the same code that will load it.
    Pack::from_vec(pack.bytes.clone())?;
    let safe: String = pack.name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let id = format!("imported-{}", safe.trim_matches('-').to_lowercase());
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    // Write beside it and rename, so that a pack in use never changes under the audio thread.
    let (part, whole) = (to.join(format!("{id}.part")), to.join(format!("{id}.ktpack")));
    std::fs::write(&part, &pack.bytes).and_then(|()| std::fs::rename(&part, &whole)).map_err(|e| e.to_string())?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_lists() {
        let dir = std::env::temp_dir().join(format!("key-thock-library-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = crate::pack::tests::sample(1);
        let id = save(mechvibes::Imported { name: "../Evil: Pack/Name".into(), bytes: bytes.clone() }, &dir).unwrap();
        assert_eq!(id, "imported-evil--pack-name");
        assert!(save(mechvibes::Imported { name: "x".into(), bytes: vec![1, 2, 3] }, &dir).is_err());
        std::fs::write(dir.join("junk.ktpack"), b"junk").unwrap();
        std::fs::write(dir.join("notes.txt"), b"hello").unwrap();
        let l = list_folder(&dir, true);
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].id.as_str(), l[0].name.as_str()), ("imported-evil--pack-name", "Test pack"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(list_folder(&dir, true).is_empty());
    }

    #[test]
    fn the_packs_that_ship_all_load() {
        let l = list_folder(&Path::new(env!("CARGO_MANIFEST_DIR")).join("packs"), false);
        assert_eq!(l.len(), 7);
        for e in l {
            let p = Pack::open(&e.path).unwrap();
            assert_eq!(p.name, e.name);
            assert!(!p.credit.is_empty() && p.rate == 48_000);
            // Every key a Mac can send has a press and a release.
            for code in (0..128).filter(|&c| crate::keys::is_real(c)) {
                let s = p.sound_for(code).unwrap_or_else(|| panic!("{}: key {code} is silent", e.name));
                assert!(p.press(s, 0).len > 900 && p.release(s).len > 300, "{}: key {code}", e.name);
            }
            // The keys that should stand out do: A, Space, Return, Delete, Shift, Command.
            let distinct: std::collections::HashSet<_> = [0, 49, 36, 51, 56, 55].map(|c| p.sound_for(c)).into();
            assert_eq!(distinct.len(), 6, "{}", e.name);
        }
    }
}
