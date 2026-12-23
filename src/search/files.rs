use ignore::WalkBuilder;
use std::path::{Path, PathBuf};

// Context: a missing folder must fail loudly; otherwise a moved path reads as "no matches".
pub fn existing_path(folder: &str) -> Result<&Path, String> {
    let path = Path::new(if folder.is_empty() { "." } else { folder });
    if path.exists() {
        return Ok(path);
    }
    let nearest = path.ancestors().skip(1).find(|p| p.exists()).unwrap_or(Path::new("."));
    Err(format!("folder not found: {folder} (nearest existing: {})", nearest.display()))
}

pub(super) fn extension(path: &Path) -> &str {
    path.extension().and_then(|e| e.to_str()).unwrap_or("")
}

// Context: the walk starts at root, not at folder, so the root .csignore still applies inside folder.
pub(super) fn source_files(root: &Path, folder: &str, ext: &str) -> Result<Vec<PathBuf>, String> {
    if !ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '|') {
        return Err("ext must look like php or js|jsx".into());
    }
    let scope = root.join(folder);
    let files = WalkBuilder::new(root)
        .standard_filters(false)
        .add_custom_ignore_filename(".csignore")
        .filter_entry(move |e| e.file_name() != ".git" && (e.path().starts_with(&scope) || scope.starts_with(e.path())))
        .build()
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| (ext.is_empty() || ext.split('|').any(|want| want == extension(p))) && p.is_file())
        .collect();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs};

    #[test]
    fn source_files_match_folder_prefix_whole_extension_and_csignore() {
        let root = env::temp_dir().join(format!("cs-files-{}", std::process::id()));
        for f in ["src/a.js", "src/a.jsx", "src/a.json", "src/a.jsx.map", "src/a.php", "vendor/b.js", "skip/c.js"] {
            let path = root.join(f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
        fs::write(root.join(".csignore"), "skip/\n").unwrap();
        let n = |folder: &str, ext: &str| source_files(&root, folder, ext).unwrap().len();
        assert_eq!(n("src", "js|jsx"), 2);
        assert_eq!(n("", "js"), 2);
        assert_eq!(n("src", "php"), 1);
        assert_eq!(n("src/a.js", ""), 1, "a single file is an exact path match");
        assert_eq!(n("./src/a.jsx/", ""), 1);
        assert_eq!(n("src/a", ""), 0, "a file stem must not match as a folder prefix");
        assert_eq!(n("skip", "js"), 0, "the root .csignore applies inside folder");
        assert!(source_files(&root, "", ".*").is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
